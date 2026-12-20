//! C ABI for the pyrite mod.
//!
//! Rules: coarse calls only, plain `#[repr(C)]` data, no JVM attach, no panics
//! across the boundary (release builds abort on panic). Bump [`PYRITE_ABI_VERSION`]
//! on every incompatible change; Java refuses to run on a mismatch.
//!
//! Nothing here depends on a game version: sections arrive in the network
//! encoding and block states are plain registry ids.

mod ring;
mod store;

pub use pyrite_core::mesh::MeshQuad as PyriteMeshQuad;
pub use pyrite_core::model::{
    BlockInfo as PyriteBlockInfo, ModelQuad as PyriteModelQuad, ModelVariant as PyriteModelVariant,
};
pub use ring::{
    PYRITE_QUEUE_HEAD_OFFSET, PYRITE_QUEUE_HEADER_SIZE, PYRITE_QUEUE_TAIL_OFFSET, PyriteSectionResult,
};
pub use store::{
    MESH_FLAG_NO_MODELS, MESH_FLAG_OVERFLOW, MESH_FLAG_SECTION_MISSING, PyriteStats, PyriteStore,
};

use pyrite_core::mesh::{LightSectionRef, MeshOut, MeshParams};

/// ABI version checked by the Java side at load time.
pub const PYRITE_ABI_VERSION: u32 = 3;

/// `pyrite_section_put_wire` error: null pointer or bad store.
pub const PYRITE_ERR_ARG: i64 = -1;
/// `pyrite_section_put_wire` error: malformed container bytes.
pub const PYRITE_ERR_WIRE: i64 = -2;

/// Where the result queue lives. See `ring.rs` for the protocol.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PyriteQueueInfo {
    pub base: *mut u8,
    pub byte_size: u64,
    pub capacity: u32,
    pub record_size: u32,
}

/// Describes one light section (2048-byte nibble array at `offset`, or `uniform`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PyriteLightLayer {
    pub uniform: u8,
    pub has_data: u8,
    pub reserved: u16,
    pub offset: u32,
}

const _: () = assert!(size_of::<PyriteLightLayer>() == 8);

/// Input parameters for `pyrite_mesh_section`.
/// `flags`: bit 0 = ambient occlusion, bit 1 = cutout leaves.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PyriteMeshParams {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub flags: u32,
    pub cardinal_light: [f32; 6],
}

const _: () = assert!(size_of::<PyriteMeshParams>() == 40);

/// Caller-owned output buffers for `pyrite_mesh_section`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PyriteMeshBuffers {
    pub quads: *mut PyriteMeshQuad,
    pub quads_cap: u32,
    pub _pad0: u32,
    pub fallbacks: *mut u16,
    pub fallbacks_cap: u32,
    pub _pad1: u32,
    pub entities: *mut u16,
    pub entities_cap: u32,
    pub _pad2: u32,
}

const _: () = assert!(size_of::<PyriteMeshBuffers>() == 48);

/// Output summary from `pyrite_mesh_section`.
/// `flags`: bit 0 = overflowed, bit 1 = section missing, bit 2 = no models loaded.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PyriteMeshOut {
    pub quad_count: u32,
    pub fallback_count: u32,
    pub entity_count: u32,
    pub flags: u32,
    pub visibility: u64,
}

const _: () = assert!(size_of::<PyriteMeshOut>() == 24);

/// Returns the ABI version of this library.
#[unsafe(no_mangle)]
pub extern "C" fn pyrite_abi_version() -> u32 {
    PYRITE_ABI_VERSION
}

/// Writes the crate version as UTF-8 into `buf` (not NUL-terminated).
/// Returns the full length; copies at most `cap` bytes.
///
/// # Safety
/// `buf` must be valid for `cap` writable bytes, or `cap` must be 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_version(buf: *mut u8, cap: usize) -> usize {
    let v = env!("CARGO_PKG_VERSION").as_bytes();
    let n = v.len().min(cap);
    if n > 0 && !buf.is_null() {
        // SAFETY: caller guarantees `buf` holds `cap >= n` bytes.
        unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), buf, n) };
    }
    v.len()
}

/// Empty call, used to measure raw downcall cost.
#[unsafe(no_mangle)]
pub extern "C" fn pyrite_noop() {}

/// Sums `len` longs. Used to measure downcall cost with a memory argument.
///
/// # Safety
/// `ptr` must point to `len` readable `i64`s, or `len` must be 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_sum_i64(ptr: *const i64, len: usize) -> i64 {
    if len == 0 || ptr.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees the slice is valid.
    let s = unsafe { std::slice::from_raw_parts(ptr, len) };
    s.iter().fold(0i64, |a, &b| a.wrapping_add(b))
}

/// Creates a section store with a result queue of at least `queue_capacity`
/// records (rounded up to a power of two). Free with `pyrite_store_free`.
#[unsafe(no_mangle)]
pub extern "C" fn pyrite_store_new(queue_capacity: u32) -> *mut PyriteStore {
    Box::into_raw(Box::new(PyriteStore::new(queue_capacity)))
}

/// Stops the worker and frees the store. The queue memory is invalid afterwards.
///
/// # Safety
/// `store` must come from `pyrite_store_new` and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_free(store: *mut PyriteStore) {
    if !store.is_null() {
        // SAFETY: ownership returns to Rust exactly once.
        drop(unsafe { Box::from_raw(store) });
    }
}

/// # Safety
/// `store` must be null or a live store.
unsafe fn store_ref<'a>(store: *const PyriteStore) -> Option<&'a PyriteStore> {
    // SAFETY: forwarded from the caller.
    unsafe { store.as_ref() }
}

/// Describes the result queue.
///
/// # Safety
/// `store` must be a live store and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_queue(store: *const PyriteStore, out: *mut PyriteQueueInfo) -> bool {
    let (Some(s), false) = (unsafe { store_ref(store) }, out.is_null()) else { return false };
    let r = s.ring();
    let info = PyriteQueueInfo {
        base: r.base(),
        byte_size: r.byte_size() as u64,
        capacity: r.capacity() as u32,
        record_size: size_of::<PyriteSectionResult>() as u32,
    };
    // SAFETY: checked non-null above.
    unsafe { out.write(info) };
    true
}

/// Sets per-block-state flags (bit 0 air, bit 1 opaque), indexed by registry id.
///
/// # Safety
/// `flags` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_set_state_flags(store: *const PyriteStore, flags: *const u8, len: usize) {
    let Some(s) = (unsafe { store_ref(store) }) else { return };
    if flags.is_null() && len > 0 {
        return;
    }
    // SAFETY: caller guarantees the slice.
    let f = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(flags, len) } };
    s.set_flags(f);
}

/// Installs the flattened block-state model table used by `pyrite_mesh_section`.
/// Returns false if any pointer is null for a non-zero length or any table range is invalid.
///
/// # Safety
/// Each non-empty pointer must reference the specified number of initialized elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_set_models(
    store: *const PyriteStore,
    blocks: *const PyriteBlockInfo,
    blocks_len: usize,
    variants: *const PyriteModelVariant,
    variants_len: usize,
    quads: *const PyriteModelQuad,
    quads_len: usize,
) -> bool {
    let Some(s) = (unsafe { store_ref(store) }) else { return false };
    if (blocks_len > 0 && blocks.is_null())
        || (variants_len > 0 && variants.is_null())
        || (quads_len > 0 && quads.is_null())
    {
        return false;
    }
    // SAFETY: caller guarantees valid slices when len > 0.
    let b = if blocks_len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(blocks, blocks_len) }.to_vec() };
    let v = if variants_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(variants, variants_len) }.to_vec()
    };
    let q = if quads_len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(quads, quads_len) }.to_vec() };
    s.set_models(b, v, q)
}

/// Meshes one mirrored chunk section into caller-provided buffers.
/// `light_layers` holds 54 entries: 27 block light followed by 27 sky light,
/// indexed `(dy + 1) * 9 + (dz + 1) * 3 + (dx + 1)`.
///
/// # Safety
/// All non-null pointers must satisfy their advertised lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_mesh_section(
    store: *const PyriteStore,
    params: *const PyriteMeshParams,
    light_layers: *const PyriteLightLayer,
    light_bytes: *const u8,
    light_bytes_len: usize,
    bufs: *const PyriteMeshBuffers,
    out: *mut PyriteMeshOut,
) -> bool {
    let (Some(s), false, false, false, false) = (
        unsafe { store_ref(store) },
        params.is_null(),
        light_layers.is_null(),
        bufs.is_null(),
        out.is_null(),
    ) else {
        return false;
    };
    if light_bytes_len > 0 && light_bytes.is_null() {
        return false;
    }
    // SAFETY: checked non-null above; caller guarantees slice lengths.
    let p = unsafe { &*params };
    let layers = unsafe { std::slice::from_raw_parts(light_layers, 54) };
    let raw_light = if light_bytes_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(light_bytes, light_bytes_len) }
    };
    let b = unsafe { &*bufs };
    if (b.quads_cap > 0 && b.quads.is_null())
        || (b.fallbacks_cap > 0 && b.fallbacks.is_null())
        || (b.entities_cap > 0 && b.entities.is_null())
    {
        return false;
    }

    let decode_layer = |l: &PyriteLightLayer| -> Option<LightSectionRef<'_>> {
        if l.has_data == 0 {
            return Some(LightSectionRef::Uniform(l.uniform));
        }
        let off = l.offset as usize;
        let end = off.checked_add(2048)?;
        let slice = raw_light.get(off..end)?;
        let arr: &[u8; 2048] = slice.try_into().ok()?;
        Some(LightSectionRef::Nibbles(arr))
    };

    let mut block_refs = [LightSectionRef::Uniform(0); 27];
    let mut sky_refs = [LightSectionRef::Uniform(0); 27];
    for i in 0..27 {
        let Some(bl) = decode_layer(&layers[i]) else { return false };
        let Some(sl) = decode_layer(&layers[27 + i]) else { return false };
        block_refs[i] = bl;
        sky_refs[i] = sl;
    }

    let mp = MeshParams {
        section_x: p.x,
        section_y: p.y,
        section_z: p.z,
        ambient_occlusion: (p.flags & 1) != 0,
        cutout_leaves: (p.flags & 2) != 0,
        cardinal_light: p.cardinal_light,
    };

    // SAFETY: checked nullness above; caller guarantees exclusive access to output buffers.
    let mut mesh_out = MeshOut {
        quads: if b.quads_cap == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(b.quads, b.quads_cap as usize) }
        },
        fallbacks: if b.fallbacks_cap == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(b.fallbacks, b.fallbacks_cap as usize) }
        },
        entities: if b.entities_cap == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(b.entities, b.entities_cap as usize) }
        },
    };

    let (st, flags) = s.mesh_section(&mp, &block_refs, &sky_refs, &mut mesh_out);
    unsafe {
        out.write(PyriteMeshOut {
            quad_count: st.quad_count,
            fallback_count: st.fallback_count,
            entity_count: st.entity_count,
            flags,
            visibility: st.visibility,
        });
    }
    true
}

/// Mirrors section `(x, y, z)` (section coordinates) from the network encoding
/// of its block-state container, then queues a mask job. Returns the put
/// sequence number (> 0) or a negative `PYRITE_ERR_*` code.
///
/// # Safety
/// `bytes` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_section_put_wire(
    store: *const PyriteStore,
    x: i32,
    y: i32,
    z: i32,
    bytes: *const u8,
    len: usize,
    max_indirect_bits: u32,
) -> i64 {
    let Some(s) = (unsafe { store_ref(store) }) else { return PYRITE_ERR_ARG };
    if bytes.is_null() || len == 0 {
        return PYRITE_ERR_ARG;
    }
    // SAFETY: caller guarantees the slice.
    let b = unsafe { std::slice::from_raw_parts(bytes, len) };
    match s.put_wire((x, y, z), b, max_indirect_bits) {
        Ok(seq) => seq as i64,
        Err(_) => PYRITE_ERR_WIRE,
    }
}

/// Drops sections `(x, min_y..min_y+count, z)`.
///
/// # Safety
/// `store` must be null or a live store.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_section_remove_column(store: *const PyriteStore, x: i32, z: i32, min_y: i32, count: u32) {
    if let Some(s) = unsafe { store_ref(store) } {
        s.remove_column(x, z, min_y, count);
    }
}

/// Drops all sections. Returns the last put sequence issued before the clear.
///
/// # Safety
/// `store` must be null or a live store.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_clear(store: *const PyriteStore) -> u32 {
    unsafe { store_ref(store) }.map_or(0, |s| s.clear())
}

/// Looks up `n` block positions (`xyz` holds `3 * n` ints) and writes their
/// state ids to `out` (`u32::MAX` when not mirrored). Returns how many were found.
///
/// # Safety
/// `xyz` must hold `3 * n` ints and `out` must hold `n` writable u32s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_sample(store: *const PyriteStore, xyz: *const i32, n: usize, out: *mut u32) -> usize {
    let Some(s) = (unsafe { store_ref(store) }) else { return 0 };
    if n == 0 || xyz.is_null() || out.is_null() {
        return 0;
    }
    let Some(xyz_len) = n.checked_mul(3) else { return 0 };
    // SAFETY: caller guarantees both slices.
    let (p, o) = unsafe { (std::slice::from_raw_parts(xyz, xyz_len), std::slice::from_raw_parts_mut(out, n)) };
    s.sample(p, o)
}

/// Mask jobs not yet finished.
///
/// # Safety
/// `store` must be null or a live store.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_pending(store: *const PyriteStore) -> u64 {
    unsafe { store_ref(store) }.map_or(0, |s| s.pending())
}

/// Writes counters to `out`.
///
/// # Safety
/// `store` must be a live store and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_store_stats(store: *const PyriteStore, out: *mut PyriteStats) -> bool {
    let (Some(s), false) = (unsafe { store_ref(store) }, out.is_null()) else { return false };
    // SAFETY: checked non-null above.
    unsafe { out.write(s.stats()) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pyrite_core::masks::{FLAG_AIR, FLAG_OPAQUE, VIS_ALL};
    use pyrite_core::model::{
        BLOCK_AIR, BLOCK_ALL_CUBIC_FACES, BLOCK_FAST_MESH, BLOCK_LIGHT_PERMEABLE,
        BLOCK_OCCLUDE_FACE_SHIFT, BLOCK_OPAQUE, BLOCK_USE_AO,
    };
    use pyrite_core::wire::encode_container;
    use pyrite_core::{PackedSection, SECTION_VOLUME};

    #[test]
    fn handshake() {
        assert_eq!(pyrite_abi_version(), PYRITE_ABI_VERSION);
        let mut b = [0u8; 32];
        let n = unsafe { pyrite_version(b.as_mut_ptr(), b.len()) };
        assert_eq!(&b[..n], env!("CARGO_PKG_VERSION").as_bytes());
        let v = [1i64, 2, 3];
        assert_eq!(unsafe { pyrite_sum_i64(v.as_ptr(), 3) }, 6);
    }

    fn pop(info: &PyriteQueueInfo) -> Option<PyriteSectionResult> {
        use std::sync::atomic::{AtomicU64, Ordering};
        unsafe {
            let tail = &*(info.base.add(PYRITE_QUEUE_TAIL_OFFSET as usize) as *const AtomicU64);
            let head = &*(info.base.add(PYRITE_QUEUE_HEAD_OFFSET as usize) as *const AtomicU64);
            let h = head.load(Ordering::Relaxed);
            if h == tail.load(Ordering::Acquire) {
                return None;
            }
            let off = PYRITE_QUEUE_HEADER_SIZE as usize + (h % info.capacity as u64) as usize * info.record_size as usize;
            let r = (info.base.add(off) as *const PyriteSectionResult).read();
            head.store(h + 1, Ordering::Release);
            Some(r)
        }
    }

    #[test]
    fn store_round_trip_through_c_abi() {
        let store = pyrite_store_new(64);
        let flags = [FLAG_AIR, FLAG_OPAQUE];
        unsafe { pyrite_store_set_state_flags(store, flags.as_ptr(), flags.len()) };

        let mut states = Box::new([0u32; SECTION_VOLUME]);
        states[5] = 1; // one stone at (5, 0, 0)
        let wire = encode_container(&PackedSection::from_states(&states), false);
        let seq = unsafe { pyrite_section_put_wire(store, 2, -1, 3, wire.as_ptr(), wire.len(), 8) };
        assert!(seq > 0);
        assert_eq!(unsafe { pyrite_section_put_wire(store, 0, 0, 0, [9u8].as_ptr(), 1, 8) }, PYRITE_ERR_WIRE);

        let xyz = [32 + 5, -16, 48, 32 + 6, -16, 48, 0, 0, 0];
        let mut out = [0u32; 3];
        assert_eq!(unsafe { pyrite_store_sample(store, xyz.as_ptr(), 3, out.as_mut_ptr()) }, 2);
        assert_eq!(out, [1, 0, u32::MAX]);

        let mut info = PyriteQueueInfo { base: std::ptr::null_mut(), byte_size: 0, capacity: 0, record_size: 0 };
        assert!(unsafe { pyrite_store_queue(store, &mut info) });
        assert_eq!(info.record_size, 32);
        let start = std::time::Instant::now();
        let r = loop {
            if let Some(r) = pop(&info) {
                break r;
            }
            assert!(start.elapsed().as_secs() < 5, "no result");
            std::thread::yield_now();
        };
        assert_eq!((r.x, r.y, r.z, r.seq as i64), (2, -1, 3, seq));
        assert_eq!((r.air, r.opaque, r.visibility), (4095, 1, VIS_ALL));
        assert_eq!(unsafe { pyrite_store_pending(store) }, 0);

        let mut st = PyriteStats::default();
        assert!(unsafe { pyrite_store_stats(store, &mut st) });
        assert_eq!(st.sections, 1);
        assert!(st.native_bytes > 0 && st.est_java_bytes > 0);
        unsafe { pyrite_section_remove_column(store, 2, 3, -4, 24) };
        assert_eq!(unsafe { pyrite_store_clear(store) } as i64, seq);
        unsafe { pyrite_store_free(store) };
    }

    #[test]
    fn concurrent_mesh_and_put_stress() {
        let store = pyrite_store_new(1024) as usize;
        let air = PyriteBlockInfo {
            flags: BLOCK_AIR | BLOCK_LIGHT_PERMEABLE,
            shade_brightness: 255,
            ..PyriteBlockInfo::default()
        };
        let occ_all = 0x3Fu16.wrapping_shl(BLOCK_OCCLUDE_FACE_SHIFT);
        let stone = PyriteBlockInfo {
            variant_start: 0,
            variant_count: 1,
            flags: BLOCK_OPAQUE | BLOCK_FAST_MESH | BLOCK_USE_AO | BLOCK_ALL_CUBIC_FACES | occ_all,
            shade_brightness: 51,
            total_weight: 1,
            ..PyriteBlockInfo::default()
        };
        let quads: Vec<PyriteModelQuad> = (0..6u8)
            .map(|f| PyriteModelQuad {
                quad_handle: f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: PyriteModelQuad::pack_layer_flags(0, true, 0),
                tint_rgb: 0x00FF_FFFF,
            })
            .collect();
        let vars = [PyriteModelVariant { quad_start: 0, quad_count: 6, weight: 1 }];
        let blocks = [air, stone];
        assert!(unsafe {
            pyrite_store_set_models(
                store as *const PyriteStore,
                blocks.as_ptr(),
                blocks.len(),
                vars.as_ptr(),
                vars.len(),
                quads.as_ptr(),
                quads.len(),
            )
        });

        let mut states = Box::new([0u32; SECTION_VOLUME]);
        for y in 0..8usize {
            for z in 0..16usize {
                for x in 0..16usize {
                    states[y * 256 + z * 16 + x] = 1;
                }
            }
        }
        let wire = encode_container(&PackedSection::from_states(&states), false);
        for x in 0..3 {
            for z in 0..3 {
                assert!(unsafe {
                    pyrite_section_put_wire(store as *const PyriteStore, x, 0, z, wire.as_ptr(), wire.len(), 8)
                } > 0);
            }
        }

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let w = wire.clone();
                std::thread::spawn(move || {
                    let s = store as *const PyriteStore;
                    let mut out_quads = vec![PyriteMeshQuad::default(); 2048];
                    let mut out_fb = vec![0u16; 256];
                    let mut out_be = vec![0u16; 256];
                    let layers = [PyriteLightLayer { uniform: 15, has_data: 0, reserved: 0, offset: 0 }; 54];
                    let mp = PyriteMeshParams {
                        x: 1,
                        y: 0,
                        z: 1,
                        flags: 1,
                        cardinal_light: [0.5, 1.0, 0.8, 0.8, 0.6, 0.6],
                    };
                    let bufs = PyriteMeshBuffers {
                        quads: out_quads.as_mut_ptr(),
                        quads_cap: out_quads.len() as u32,
                        _pad0: 0,
                        fallbacks: out_fb.as_mut_ptr(),
                        fallbacks_cap: out_fb.len() as u32,
                        _pad1: 0,
                        entities: out_be.as_mut_ptr(),
                        entities_cap: out_be.len() as u32,
                        _pad2: 0,
                    };
                    for i in 0..40 {
                        if i % 10 == 0 {
                            let _ = unsafe { pyrite_section_put_wire(s, 1, 0, 1, w.as_ptr(), w.len(), 8) };
                        }
                        let mut mo = PyriteMeshOut::default();
                        assert!(unsafe {
                            pyrite_mesh_section(s, &mp, layers.as_ptr(), std::ptr::null(), 0, &bufs, &mut mo)
                        });
                        assert_eq!(mo.flags, 0);
                        assert_eq!(mo.quad_count, 256 + 256); // top + bottom exposed slab faces
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        unsafe { pyrite_store_free(store as *mut PyriteStore) };
    }
}
