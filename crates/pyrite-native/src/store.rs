//! Off-heap column-keyed mirror of client chunk sections plus the mask worker.

use crate::ring::{PyriteSectionResult, Ring};
use pyrite_core::masks::{self, FLAG_AIR, FLAG_OPAQUE, VIS_ALL};
use pyrite_core::mesh::{
    self, LIGHT_GRID_LEN, LightSectionRef, MeshOut, MeshParams, MeshStats,
    STATE_GRID_LEN, state_grid_idx,
};
use pyrite_core::model::{BLOCK_AIR, BLOCK_HAS_ENTITY, BlockInfo, ModelQuad, ModelTable, ModelVariant};
use pyrite_core::wire::{self, WireError};
use pyrite_core::{BlockStateId, PackedSection, SECTION_VOLUME};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

type Key = (i32, i32, i32);

/// Approximate overhead of `Arc` inner control block (strong/weak counts) +
/// `PackedSection` payload size when stored in `SectionSlot::Packed`.
const PACKED_ARC_OVERHEAD: u64 = 16 + size_of::<PackedSection>() as u64;

/// Approximate vanilla heap cost of a single-value block-state container
/// (container + data record + zero-bit storage + single-value palette).
const JAVA_UNIFORM_BYTES: u64 = 24 + 24 + 16 + 16;

/// Counters reported to Java.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PyriteStats {
    /// Sections currently mirrored.
    pub sections: u64,
    /// Bytes held by Rust for those sections (columns, slots, data, palettes).
    pub native_bytes: u64,
    /// Estimate of what the client keeps on the Java heap for the same sections.
    pub est_java_bytes: u64,
    /// Mask jobs submitted / finished.
    pub jobs_submitted: u64,
    pub jobs_completed: u64,
    /// Bytes of the result queue.
    pub queue_bytes: u64,
}

enum SectionSlot {
    Empty,
    Uniform(BlockStateId),
    Packed(Arc<PackedSection>),
}

const _: () = assert!(size_of::<SectionSlot>() <= 16);

impl SectionSlot {
    fn is_empty(&self) -> bool {
        matches!(self, SectionSlot::Empty)
    }

    fn native_packed_bytes(&self) -> u64 {
        match self {
            SectionSlot::Packed(arc) => PACKED_ARC_OVERHEAD + arc.heap_bytes() as u64,
            SectionSlot::Empty | SectionSlot::Uniform(_) => 0,
        }
    }

    fn java_bytes(&self) -> u64 {
        match self {
            SectionSlot::Empty => 0,
            SectionSlot::Uniform(_) => JAVA_UNIFORM_BYTES,
            SectionSlot::Packed(arc) => est_java_bytes(arc),
        }
    }
}

enum SectionRef {
    Uniform(BlockStateId),
    Packed(Arc<PackedSection>),
}

struct Column {
    min_y: i32,
    sections: Box<[SectionSlot]>,
}

struct ColumnMap {
    columns: HashMap<(i32, i32), Column>,
    section_count: u64,
    slot_array_bytes: u64,
    packed_bytes: u64,
    est_java_bytes: u64,
}

impl ColumnMap {
    fn new() -> Self {
        Self {
            columns: HashMap::new(),
            section_count: 0,
            slot_array_bytes: 0,
            packed_bytes: 0,
            est_java_bytes: 0,
        }
    }

    fn len(&self) -> u64 {
        self.section_count
    }

    fn native_bytes(&self) -> u64 {
        let map_entry = (size_of::<((i32, i32), Column)>() + 8) as u64;
        self.columns.capacity() as u64 * map_entry + self.slot_array_bytes + self.packed_bytes
    }

    fn est_java_bytes(&self) -> u64 {
        self.est_java_bytes
    }

    fn insert(&mut self, key: Key, section: PackedSection) {
        let (x, y, z) = key;
        let new_slot = match section.uniform_state() {
            Some(st) => SectionSlot::Uniform(st),
            None => SectionSlot::Packed(Arc::new(section)),
        };
        let new_packed = new_slot.native_packed_bytes();
        let new_java = new_slot.java_bytes();

        let col = self.columns.entry((x, z)).or_insert_with(|| {
            let slot_bytes = size_of::<SectionSlot>() as u64;
            self.slot_array_bytes += slot_bytes;
            Column { min_y: y, sections: vec![SectionSlot::Empty].into_boxed_slice() }
        });

        let old_len = col.sections.len();
        let old_min = col.min_y as i64;
        let end_y = old_min + old_len as i64;
        if (y as i64) < old_min || (y as i64) >= end_y {
            let new_min = col.min_y.min(y);
            let new_end = end_y.max(y as i64 + 1);
            let new_len = (new_end - new_min as i64) as usize;
            let shift = (old_min - new_min as i64) as usize;
            let mut next = Vec::with_capacity(new_len);
            next.resize_with(new_len, || SectionSlot::Empty);
            for (i, slot) in std::mem::take(&mut col.sections).into_vec().into_iter().enumerate() {
                next[shift + i] = slot;
            }
            col.min_y = new_min;
            col.sections = next.into_boxed_slice();
            let slot_size = size_of::<SectionSlot>() as u64;
            self.slot_array_bytes = self
                .slot_array_bytes
                .saturating_sub(old_len as u64 * slot_size)
                .saturating_add(new_len as u64 * slot_size);
        }

        let idx = (y as i64 - col.min_y as i64) as usize;
        let old = std::mem::replace(&mut col.sections[idx], new_slot);
        let old_empty = old.is_empty();
        self.packed_bytes = self.packed_bytes.saturating_sub(old.native_packed_bytes()) + new_packed;
        self.est_java_bytes = self.est_java_bytes.saturating_sub(old.java_bytes()) + new_java;
        if old_empty {
            self.section_count += 1;
        }
    }

    fn get(&self, key: Key) -> Option<SectionRef> {
        let (x, y, z) = key;
        let col = self.columns.get(&(x, z))?;
        let idx = y as i64 - col.min_y as i64;
        if idx < 0 {
            return None;
        }
        match col.sections.get(idx as usize)? {
            SectionSlot::Empty => None,
            SectionSlot::Uniform(st) => Some(SectionRef::Uniform(*st)),
            SectionSlot::Packed(arc) => Some(SectionRef::Packed(arc.clone())),
        }
    }

    fn get_block(&self, wx: i32, wy: i32, wz: i32) -> Option<BlockStateId> {
        let col = self.columns.get(&(wx >> 4, wz >> 4))?;
        let sy = wy >> 4;
        let idx = sy as i64 - col.min_y as i64;
        if idx < 0 {
            return None;
        }
        match col.sections.get(idx as usize)? {
            SectionSlot::Empty => None,
            SectionSlot::Uniform(st) => Some(*st),
            SectionSlot::Packed(arc) => Some(arc.get(wx as u32 & 15, wy as u32 & 15, wz as u32 & 15)),
        }
    }

    fn remove_column(&mut self, x: i32, z: i32, min_y: i32, count: u32) {
        let Some(col) = self.columns.get_mut(&(x, z)) else { return };
        let col_min = col.min_y as i64;
        let col_end = col_min + col.sections.len() as i64;
        let rm_min = min_y as i64;
        let rm_end = rm_min + count as i64;
        let lo = col_min.max(rm_min);
        let hi = col_end.min(rm_end);
        for y in lo..hi {
            let idx = (y - col_min) as usize;
            let old = std::mem::replace(&mut col.sections[idx], SectionSlot::Empty);
            if !old.is_empty() {
                self.section_count -= 1;
                self.packed_bytes = self.packed_bytes.saturating_sub(old.native_packed_bytes());
                self.est_java_bytes = self.est_java_bytes.saturating_sub(old.java_bytes());
            }
        }
        if col.sections.iter().all(SectionSlot::is_empty) {
            let removed = self.columns.remove(&(x, z)).unwrap();
            let slot_bytes = removed.sections.len() as u64 * size_of::<SectionSlot>() as u64;
            self.slot_array_bytes = self.slot_array_bytes.saturating_sub(slot_bytes);
        }
    }

    fn clear(&mut self) {
        self.columns.clear();
        self.section_count = 0;
        self.slot_array_bytes = 0;
        self.packed_bytes = 0;
        self.est_java_bytes = 0;
    }
}

struct Job {
    key: Key,
    seq: u32,
}

struct Shared {
    sections: RwLock<ColumnMap>,
    flags: RwLock<Arc<Vec<u8>>>,
    models: RwLock<Option<Arc<ModelTable>>>,
    ring: Ring,
    seq: AtomicU32,
    submitted: AtomicU64,
    completed: AtomicU64,
    shutdown: AtomicBool,
}

thread_local! {
    static SCRATCH_STATES: RefCell<Box<[BlockStateId; STATE_GRID_LEN]>> =
        RefCell::new(Box::new([0u32; STATE_GRID_LEN]));
    static SCRATCH_CENTER: RefCell<Box<[BlockStateId; SECTION_VOLUME]>> =
        RefCell::new(Box::new([0u32; SECTION_VOLUME]));
    static SCRATCH_LIGHT: RefCell<Box<[u8; LIGHT_GRID_LEN]>> =
        RefCell::new(Box::new([0u8; LIGHT_GRID_LEN]));
}

/// Outcome flags returned from `PyriteStore::mesh_section`.
pub const MESH_FLAG_OVERFLOW: u32 = 1;
pub const MESH_FLAG_SECTION_MISSING: u32 = 2;
pub const MESH_FLAG_NO_MODELS: u32 = 4;

pub struct PyriteStore {
    shared: Arc<Shared>,
    tx: Mutex<Option<Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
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
            sections: RwLock::new(ColumnMap::new()),
            flags: RwLock::new(Arc::new(Vec::new())),
            models: RwLock::new(None),
            ring: Ring::new(queue_capacity),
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

    /// Replaces the validated model table used by `mesh_section`.
    pub fn set_models(&self, blocks: Vec<BlockInfo>, variants: Vec<ModelVariant>, quads: Vec<ModelQuad>) -> bool {
        let Some(table) = ModelTable::new(blocks, variants, quads) else {
            return false;
        };
        *lock(self.shared.models.write()) = Some(Arc::new(table));
        true
    }

    /// Meshes one mirrored section into caller-provided buffers.
    ///
    /// Acquires only shared read locks to unpack the 20x20x20 neighborhood and
    /// grab the immutable `Arc<ModelTable>`, releasing both before running the
    /// mesher itself.
    pub fn mesh_section(
        &self,
        params: &MeshParams,
        block_lights: &[LightSectionRef<'_>; 27],
        sky_lights: &[LightSectionRef<'_>; 27],
        out: &mut MeshOut<'_>,
    ) -> (MeshStats, u32) {
        let Some(models) = lock(self.shared.models.read()).clone() else {
            return (MeshStats { visibility: VIS_ALL, ..MeshStats::default() }, MESH_FLAG_NO_MODELS);
        };

        let key = (params.section_x, params.section_y, params.section_z);
        SCRATCH_STATES.with(|sg_cell| {
            SCRATCH_CENTER.with(|c_cell| {
                SCRATCH_LIGHT.with(|lg_cell| {
                    let mut sg = sg_cell.borrow_mut();
                    let mut center_buf = c_cell.borrow_mut();
                    let mut lg = lg_cell.borrow_mut();

                    {
                        let map = lock(self.shared.sections.read());
                        let Some(center) = map.get(key) else {
                            return (
                                MeshStats { visibility: VIS_ALL, ..MeshStats::default() },
                                MESH_FLAG_SECTION_MISSING,
                            );
                        };
                        if let SectionRef::Uniform(st) = &center {
                            let bi = models.block(*st);
                            if (bi.flags & BLOCK_AIR) != 0 && (bi.flags & BLOCK_HAS_ENTITY) == 0 {
                                return (MeshStats { visibility: VIS_ALL, ..MeshStats::default() }, 0);
                            }
                        }

                        // Fill interior (2..18) from center.
                        match center {
                            SectionRef::Uniform(st) => {
                                for y in 0..16usize {
                                    for z in 0..16usize {
                                        let base = state_grid_idx(2, y + 2, z + 2);
                                        sg[base..base + 16].fill(st);
                                    }
                                }
                            }
                            SectionRef::Packed(arc) => {
                                arc.unpack_all(&mut center_buf);
                                for y in 0..16usize {
                                    for z in 0..16usize {
                                        let src = y * 256 + z * 16;
                                        let dst = state_grid_idx(2, y + 2, z + 2);
                                        sg[dst..dst + 16].copy_from_slice(&center_buf[src..src + 16]);
                                    }
                                }
                            }
                        }

                        // Fill 2-block border from the 26 surrounding sections.
                        for dy in -1..=1i32 {
                            let (gy_start, by_start, len_y) = border_range(dy);
                            for dz in -1..=1i32 {
                                let (gz_start, bz_start, len_z) = border_range(dz);
                                for dx in -1..=1i32 {
                                    if dx == 0 && dy == 0 && dz == 0 {
                                        continue;
                                    }
                                    let (gx_start, bx_start, len_x) = border_range(dx);
                                    let nkey = (key.0 + dx, key.1 + dy, key.2 + dz);
                                    match map.get(nkey) {
                                        None => fill_box(&mut sg, gx_start, gy_start, gz_start, len_x, len_y, len_z, 0),
                                        Some(SectionRef::Uniform(st)) => {
                                            fill_box(&mut sg, gx_start, gy_start, gz_start, len_x, len_y, len_z, st);
                                        }
                                        Some(SectionRef::Packed(arc)) => {
                                            arc.unpack_all(&mut center_buf);
                                            for y in 0..len_y {
                                                for z in 0..len_z {
                                                    let src = (by_start + y) * 256 + (bz_start + z) * 16 + bx_start;
                                                    let dst = state_grid_idx(gx_start, gy_start + y, gz_start + z);
                                                    sg[dst..dst + len_x].copy_from_slice(&center_buf[src..src + len_x]);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } // Read lock dropped before lighting unpack & meshing.

                    mesh::fill_light_grid(block_lights, sky_lights, &mut lg);
                    let stats = mesh::mesh_section(&sg, &lg, &models, params, out);
                    let flags = if stats.overflowed { MESH_FLAG_OVERFLOW } else { 0 };
                    (stats, flags)
                })
            })
        })
    }

    /// Mirror one section from its network encoding. Returns the put sequence.
    pub fn put_wire(&self, key: Key, bytes: &[u8], max_indirect_bits: u32) -> Result<u32, WireError> {
        let section = wire::parse_container(bytes, max_indirect_bits)?;
        lock(self.shared.sections.write()).insert(key, section);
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
        lock(self.shared.sections.write()).remove_column(x, z, min_y, count);
    }

    /// Drop every section. Returns the last sequence issued before the clear,
    /// so the consumer can ignore older results still in flight.
    pub fn clear(&self) -> u32 {
        lock(self.shared.sections.write()).clear();
        self.shared.seq.load(Ordering::Relaxed)
    }

    /// Look up block states at world positions. Missing sections yield `u32::MAX`.
    pub fn sample(&self, xyz: &[i32], out: &mut [u32]) -> usize {
        let map = lock(self.shared.sections.read());
        let mut found = 0;
        for (p, o) in xyz.as_chunks::<3>().0.iter().zip(out.iter_mut()) {
            *o = match map.get_block(p[0], p[1], p[2]) {
                Some(st) => {
                    found += 1;
                    st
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
        let map = lock(sh.sections.read());
        PyriteStats {
            sections: map.len(),
            native_bytes: map.native_bytes(),
            est_java_bytes: map.est_java_bytes(),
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

/// Maps neighbor offset `d in -1..=1` to `(grid_start, section_start, len)`.
#[inline]
const fn border_range(d: i32) -> (usize, usize, usize) {
    match d {
        -1 => (0, 14, 2),
        1 => (18, 0, 2),
        _ => (2, 0, 16),
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn fill_box(
    sg: &mut [BlockStateId; STATE_GRID_LEN],
    gx: usize,
    gy: usize,
    gz: usize,
    lx: usize,
    ly: usize,
    lz: usize,
    val: BlockStateId,
) {
    for y in 0..ly {
        for z in 0..lz {
            let dst = state_grid_idx(gx, gy + y, gz + z);
            sg[dst..dst + lx].fill(val);
        }
    }
}

fn uniform_masks(state: BlockStateId, flags: &[u8]) -> masks::SectionMasks {
    let f = flags.get(state as usize).copied().unwrap_or(0);
    let opaque = f & FLAG_OPAQUE != 0;
    masks::SectionMasks {
        air: if f & FLAG_AIR != 0 { 4096 } else { 0 },
        opaque: if opaque { 4096 } else { 0 },
        face_full: if opaque { 0x3f } else { 0 },
        visibility: if opaque { 0 } else { VIS_ALL },
    }
}

fn worker(sh: Arc<Shared>, rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        let section = lock(sh.sections.read()).get(job.key);
        if let Some(section) = section {
            let flags = lock(sh.flags.read()).clone();
            let m = match section {
                SectionRef::Uniform(st) => uniform_masks(st, &flags),
                SectionRef::Packed(arc) => masks::compute(&arc, &flags),
            };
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

#[cfg(test)]
mod tests {
    use super::*;
    use pyrite_core::SECTION_VOLUME;

    #[test]
    fn column_map_growth_and_partial_removal() {
        let mut map = ColumnMap::new();
        map.insert((1, 2, -3), PackedSection::single(10));
        map.insert((1, -4, -3), PackedSection::single(20));
        map.insert((1, 10, -3), PackedSection::single(30));
        assert_eq!(map.len(), 3);
        assert_eq!(map.get_block(16, 32, -48), Some(10));
        assert_eq!(map.get_block(16, -64, -48), Some(20));
        assert_eq!(map.get_block(16, 160, -48), Some(30));
        assert_eq!(map.get_block(16, 0, -48), None);

        // Partial remove leaves remaining sections intact and column alive.
        map.remove_column(1, -3, -4, 10);
        assert_eq!(map.len(), 1);
        assert_eq!(map.get_block(16, -64, -48), None);
        assert_eq!(map.get_block(16, 32, -48), None);
        assert_eq!(map.get_block(16, 160, -48), Some(30));

        // Remove rest drops column entry and frees slot array accounting.
        map.remove_column(1, -3, 10, 5);
        assert_eq!(map.len(), 0);
        assert_eq!(map.columns.len(), 0);
        assert_eq!(map.slot_array_bytes, 0);
        assert_eq!(map.packed_bytes, 0);
        assert_eq!(map.est_java_bytes(), 0);

        // Edge bounds: y == i32::MAX and count == u32::MAX must not overflow or no-op.
        map.insert((2, i32::MAX, 2), PackedSection::single(99));
        assert!(matches!(map.get((2, i32::MAX, 2)), Some(SectionRef::Uniform(99))));
        map.remove_column(2, 2, i32::MAX - 2, u32::MAX);
        assert_eq!(map.len(), 0);
    }

    #[test]
    fn compact_storage_beats_java_estimate() {
        let mut map = ColumnMap::new();
        let mut terrain = Box::new([0u32; SECTION_VOLUME]);
        for (i, v) in terrain.iter_mut().enumerate() {
            *v = ((i * 7919) % 37) as u32 + 1;
        }
        let packed = PackedSection::from_states(&terrain);

        // 500 uniform + 500 paletted sections across 50 columns of height 20.
        for col in 0..50i32 {
            for y in 0..10i32 {
                map.insert((col, y, 0), packed.clone());
            }
            for y in 10..20i32 {
                map.insert((col, y, 0), PackedSection::single(0));
            }
        }
        assert_eq!(map.len(), 1000);
        let native = map.native_bytes();
        let java = map.est_java_bytes();
        // Expect strictly smaller than Java estimate (typically ~30-45% smaller).
        assert!(
            native * 100 < java * 85,
            "expected native ({native}) < 85% of java est ({java})"
        );
    }
}
