//! Off-heap mirror of client chunk sections plus the mask worker.

use crate::ring::{PyriteSectionResult, Ring};
use pyrite_core::PackedSection;
use pyrite_core::masks;
use pyrite_core::wire::{self, WireError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

type Key = (i32, i32, i32);

/// Rough per-entry cost of the map, the `Arc` and the section header.
const ENTRY_OVERHEAD: u64 = 96;

/// Counters reported to Java.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PyriteStats {
    /// Sections currently mirrored.
    pub sections: u64,
    /// Bytes held by Rust for those sections (data, palettes, map entries).
    pub native_bytes: u64,
    /// Estimate of what the client keeps on the Java heap for the same sections.
    pub est_java_bytes: u64,
    /// Mask jobs submitted / finished.
    pub jobs_submitted: u64,
    pub jobs_completed: u64,
    /// Bytes of the result queue.
    pub queue_bytes: u64,
}

struct Job {
    key: Key,
    seq: u32,
}

struct Shared {
    sections: RwLock<HashMap<Key, Arc<PackedSection>>>,
    flags: RwLock<Arc<Vec<u8>>>,
    ring: Ring,
    native_bytes: AtomicU64,
    est_java_bytes: AtomicU64,
    seq: AtomicU32,
    submitted: AtomicU64,
    completed: AtomicU64,
    shutdown: AtomicBool,
}

pub struct PyriteStore {
    shared: Arc<Shared>,
    tx: Mutex<Option<Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn native_bytes(s: &PackedSection) -> u64 {
    s.heap_bytes() as u64 + ENTRY_OVERHEAD
}

/// Approximate vanilla heap cost of one block-state container (compressed
/// oops, 16-byte array headers). Only used for the debug comparison.
fn est_java_bytes(s: &PackedSection) -> u64 {
    let container = 24 + 24; // container object + data record
    let storage = if s.bits() == 0 { 16 } else { 32 + 16 + s.data().len() as u64 * 8 };
    let n = s.palette().len() as u64;
    let palette = match (s.bits(), n) {
        (0, _) => 16,
        (_, 0) => 16,                            // global palette, shared
        (b, n) if b <= 4 => 24 + 16 + 4 * n,     // linear: one reference array
        (_, n) => 48 + 3 * (16 + 8 * n) + 16 * n, // id bi-map: keys, values, ids
    };
    container + storage + palette
}

fn lock<T>(r: std::sync::LockResult<T>) -> T {
    r.unwrap_or_else(|e| e.into_inner())
}

impl PyriteStore {
    pub fn new(queue_capacity: u32) -> Self {
        let shared = Arc::new(Shared {
            sections: RwLock::new(HashMap::new()),
            flags: RwLock::new(Arc::new(Vec::new())),
            ring: Ring::new(queue_capacity),
            native_bytes: AtomicU64::new(0),
            est_java_bytes: AtomicU64::new(0),
            seq: AtomicU32::new(0),
            submitted: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
        });
        let (tx, rx) = channel();
        let s = shared.clone();
        let worker = std::thread::Builder::new()
            .name("pyrite-masks".into())
            .spawn(move || worker(s, rx))
            .ok();
        Self { shared, tx: Mutex::new(Some(tx)), worker: Mutex::new(worker) }
    }

    pub fn ring(&self) -> &Ring {
        &self.shared.ring
    }

    pub fn set_flags(&self, flags: &[u8]) {
        *lock(self.shared.flags.write()) = Arc::new(flags.to_vec());
    }

    /// Mirror one section from its network encoding. Returns the put sequence.
    pub fn put_wire(&self, key: Key, bytes: &[u8], max_indirect_bits: u32) -> Result<u32, WireError> {
        let section = Arc::new(wire::parse_container(bytes, max_indirect_bits)?);
        let (nb, jb) = (native_bytes(&section), est_java_bytes(&section));
        let old = lock(self.shared.sections.write()).insert(key, section);
        self.shared.native_bytes.fetch_add(nb, Ordering::Relaxed);
        self.shared.est_java_bytes.fetch_add(jb, Ordering::Relaxed);
        if let Some(old) = old {
            self.shared.native_bytes.fetch_sub(native_bytes(&old), Ordering::Relaxed);
            self.shared.est_java_bytes.fetch_sub(est_java_bytes(&old), Ordering::Relaxed);
        }
        let seq = self
            .shared
            .seq
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                let next = v.wrapping_add(1);
                Some(if next == 0 { 1 } else { next })
            })
            .map(|v| {
                let next = v.wrapping_add(1);
                if next == 0 { 1 } else { next }
            })
            .unwrap_or(1);
        if let Some(tx) = lock(self.tx.lock()).as_ref() {
            self.shared.submitted.fetch_add(1, Ordering::Relaxed);
            if tx.send(Job { key, seq }).is_err() {
                self.shared.completed.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(seq)
    }

    pub fn remove_column(&self, x: i32, z: i32, min_y: i32, count: u32) {
        let mut map = lock(self.shared.sections.write());
        for y in min_y..min_y.saturating_add(count as i32) {
            if let Some(old) = map.remove(&(x, y, z)) {
                self.shared.native_bytes.fetch_sub(native_bytes(&old), Ordering::Relaxed);
                self.shared.est_java_bytes.fetch_sub(est_java_bytes(&old), Ordering::Relaxed);
            }
        }
    }

    /// Drop every section. Returns the last sequence issued before the clear,
    /// so the consumer can ignore older results still in flight.
    pub fn clear(&self) -> u32 {
        lock(self.shared.sections.write()).clear();
        self.shared.native_bytes.store(0, Ordering::Relaxed);
        self.shared.est_java_bytes.store(0, Ordering::Relaxed);
        self.shared.seq.load(Ordering::Relaxed)
    }

    /// Look up block states at world positions. Missing sections yield `u32::MAX`.
    pub fn sample(&self, xyz: &[i32], out: &mut [u32]) -> usize {
        let map = lock(self.shared.sections.read());
        let mut found = 0;
        for (p, o) in xyz.as_chunks::<3>().0.iter().zip(out.iter_mut()) {
            let key = (p[0] >> 4, p[1] >> 4, p[2] >> 4);
            *o = match map.get(&key) {
                Some(s) => {
                    found += 1;
                    s.get(p[0] as u32 & 15, p[1] as u32 & 15, p[2] as u32 & 15)
                }
                None => u32::MAX,
            };
        }
        found
    }

    pub fn pending(&self) -> u64 {
        let done = self.shared.completed.load(Ordering::Acquire);
        self.shared.submitted.load(Ordering::Relaxed).saturating_sub(done)
    }

    pub fn stats(&self) -> PyriteStats {
        let sh = &self.shared;
        PyriteStats {
            sections: lock(sh.sections.read()).len() as u64,
            native_bytes: sh.native_bytes.load(Ordering::Relaxed),
            est_java_bytes: sh.est_java_bytes.load(Ordering::Relaxed),
            jobs_submitted: sh.submitted.load(Ordering::Relaxed),
            jobs_completed: sh.completed.load(Ordering::Relaxed),
            queue_bytes: sh.ring.byte_size() as u64,
        }
    }
}

impl Drop for PyriteStore {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        lock(self.tx.lock()).take();
        if let Some(w) = lock(self.worker.lock()).take() {
            let _ = w.join();
        }
    }
}

fn worker(sh: Arc<Shared>, rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        let section = lock(sh.sections.read()).get(&job.key).cloned();
        if let Some(section) = section {
            let flags = lock(sh.flags.read()).clone();
            let m = masks::compute(&section, &flags);
            let mut f = 0u8;
            if m.air == 4096 {
                f |= 1;
            }
            if m.opaque == 4096 {
                f |= 2;
            }
            if flags.is_empty() {
                f |= 4;
            }
            let r = PyriteSectionResult {
                x: job.key.0,
                y: job.key.1,
                z: job.key.2,
                air: m.air,
                opaque: m.opaque,
                face_full: m.face_full,
                flags: f,
                reserved: 0,
                seq: job.seq,
                visibility: m.visibility,
            };
            while !sh.ring.try_push(&r) {
                if sh.shutdown.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        sh.completed.fetch_add(1, Ordering::Release);
    }
}
