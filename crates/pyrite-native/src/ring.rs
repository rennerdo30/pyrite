//! Single-producer/single-consumer ring in Rust-owned memory.
//!
//! The Rust worker is the only producer; the Java client thread is the only
//! consumer and reads the memory directly as a `MemorySegment`. Layout:
//!
//! ```text
//! [0..8)    tail  u64  written by the producer (release), read by Java (acquire)
//! [64..72)  head  u64  written by Java (release), read by the producer (acquire)
//! [128..)   capacity x 32-byte PyriteSectionResult records
//! ```

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

/// Byte offset of the producer index.
pub const PYRITE_QUEUE_TAIL_OFFSET: u32 = 0;
/// Byte offset of the consumer index.
pub const PYRITE_QUEUE_HEAD_OFFSET: u32 = 64;
/// Byte offset of the first record.
pub const PYRITE_QUEUE_HEADER_SIZE: u32 = 128;

/// One mask result. `flags`: bit 0 empty (all air), bit 1 full (all opaque),
/// bit 2 computed without a state flag table.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PyriteSectionResult {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub air: u16,
    pub opaque: u16,
    pub face_full: u8,
    pub flags: u8,
    pub reserved: u16,
    /// Sequence number of the put that produced this result.
    pub seq: u32,
    /// Face-to-face visibility bits (`a + b * 6`).
    pub visibility: u64,
}

const RECORD: usize = size_of::<PyriteSectionResult>();
const _: () = assert!(RECORD == 32);

pub struct Ring {
    base: NonNull<u8>,
    capacity: u64,
    layout: Layout,
}

// SAFETY: the ring is only touched through atomics plus slots that the SPSC
// protocol hands to exactly one side at a time.
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    /// `capacity` is rounded up to a power of two (minimum 64).
    pub fn new(capacity: u32) -> Self {
        let capacity = (capacity.max(64) as u64).next_power_of_two();
        let size = PYRITE_QUEUE_HEADER_SIZE as usize + capacity as usize * RECORD;
        let layout = Layout::from_size_align(size, 64).unwrap_or_else(|_| std::process::abort());
        // SAFETY: non-zero size.
        let ptr = unsafe { alloc_zeroed(layout) };
        let base = NonNull::new(ptr).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
        Self { base, capacity, layout }
    }

    pub fn base(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    pub fn byte_size(&self) -> usize {
        self.layout.size()
    }

    fn index(&self, offset: u32) -> &AtomicU64 {
        // SAFETY: offsets are 64-aligned inside the allocation.
        unsafe { &*(self.base.as_ptr().add(offset as usize) as *const AtomicU64) }
    }

    fn slot(&self, i: u64) -> *mut PyriteSectionResult {
        let off = PYRITE_QUEUE_HEADER_SIZE as usize + (i & (self.capacity - 1)) as usize * RECORD;
        // SAFETY: in bounds by construction.
        unsafe { self.base.as_ptr().add(off) as *mut PyriteSectionResult }
    }

    /// Producer side. Returns false when the ring is full.
    pub fn try_push(&self, r: &PyriteSectionResult) -> bool {
        let tail = self.index(PYRITE_QUEUE_TAIL_OFFSET).load(Ordering::Relaxed);
        let head = self.index(PYRITE_QUEUE_HEAD_OFFSET).load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= self.capacity {
            return false;
        }
        // SAFETY: the slot is free (consumer is behind `head`).
        unsafe { self.slot(tail).write(*r) };
        self.index(PYRITE_QUEUE_TAIL_OFFSET).store(tail + 1, Ordering::Release);
        true
    }

    /// Consumer side, for tests. Java implements the same protocol.
    #[cfg(test)]
    pub fn pop(&self) -> Option<PyriteSectionResult> {
        let head = self.index(PYRITE_QUEUE_HEAD_OFFSET).load(Ordering::Relaxed);
        let tail = self.index(PYRITE_QUEUE_TAIL_OFFSET).load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        // SAFETY: the slot was published by the release store of `tail`.
        let r = unsafe { self.slot(head).read() };
        self.index(PYRITE_QUEUE_HEAD_OFFSET).store(head + 1, Ordering::Release);
        Some(r)
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` with the same layout.
        unsafe { dealloc(self.base.as_ptr(), self.layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_and_full() {
        let r = Ring::new(1);
        assert_eq!(r.capacity(), 64);
        for i in 0..64 {
            assert!(r.try_push(&PyriteSectionResult { seq: i, ..Default::default() }));
        }
        assert!(!r.try_push(&PyriteSectionResult::default()));
        assert_eq!(r.pop().unwrap().seq, 0);
        assert!(r.try_push(&PyriteSectionResult { seq: 64, ..Default::default() }));
        for i in 1..=64 {
            assert_eq!(r.pop().unwrap().seq, i);
        }
        assert!(r.pop().is_none());
    }
}
