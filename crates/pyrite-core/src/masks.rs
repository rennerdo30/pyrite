//! Cheap per-section derivatives used for culling.
//!
//! Visibility follows the client's cave-culling graph: a set of 36 bits where
//! bit `a + b * 6` means faces `a` and `b` are connected through non-opaque
//! blocks. Face order: down, up, north, south, west, east.

use crate::section::{BlockStateId, PackedSection, SECTION_VOLUME};

/// State flag: the block is air.
pub const FLAG_AIR: u8 = 1;
/// State flag: the block is a full opaque cube for culling.
pub const FLAG_OPAQUE: u8 = 2;

/// All 36 face pairs visible.
pub const VIS_ALL: u64 = (1 << 36) - 1;

pub const FACE_DOWN: u32 = 0;
pub const FACE_UP: u32 = 1;
pub const FACE_NORTH: u32 = 2;
pub const FACE_SOUTH: u32 = 3;
pub const FACE_WEST: u32 = 4;
pub const FACE_EAST: u32 = 5;

#[inline]
const fn bit8(face: u32) -> u8 {
    1u8.wrapping_shl(face)
}

#[inline]
const fn bit64(i: usize) -> u64 {
    1u64.wrapping_shl(i as u32)
}

/// Result of [`compute`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SectionMasks {
    /// Number of air blocks (0..=4096).
    pub air: u16,
    /// Number of opaque blocks (0..=4096).
    pub opaque: u16,
    /// Bit `face` set when that whole 16x16 face layer is opaque.
    pub face_full: u8,
    /// Face-to-face visibility bits.
    pub visibility: u64,
}

#[inline]
fn flags_of(table: &[u8], id: BlockStateId) -> u8 {
    table.get(id as usize).copied().unwrap_or(0)
}

/// Compute masks for one section. `flags` is indexed by global block-state id.
pub fn compute(section: &PackedSection, flags: &[u8]) -> SectionMasks {
    if section.bits() == 0 {
        let f = flags_of(flags, section.palette()[0]);
        let opaque = f & FLAG_OPAQUE != 0;
        return SectionMasks {
            air: if f & FLAG_AIR != 0 { 4096 } else { 0 },
            opaque: if opaque { 4096 } else { 0 },
            face_full: if opaque { 0x3f } else { 0 },
            visibility: if opaque { 0 } else { VIS_ALL },
        };
    }
    let palette_flags: Vec<u8> = section.palette().iter().map(|&id| flags_of(flags, id)).collect();
    let mut opaque_bits = [0u64; SECTION_VOLUME / 64];
    let (mut air, mut opaque) = (0u32, 0u32);
    for i in 0..SECTION_VOLUME {
        let raw = section.raw(i);
        let f = if palette_flags.is_empty() {
            flags_of(flags, raw)
        } else {
            palette_flags.get(raw as usize).copied().unwrap_or(0)
        };
        air += (f & FLAG_AIR != 0) as u32;
        if f & FLAG_OPAQUE != 0 {
            opaque += 1;
            opaque_bits[i / 64] |= bit64(i % 64);
        }
    }
    SectionMasks {
        air: air as u16,
        opaque: opaque as u16,
        face_full: face_full(&opaque_bits),
        visibility: compute_visibility_from_opaque(&opaque_bits, opaque),
    }
}

#[inline]
fn is_set(bits: &[u64; 64], i: usize) -> bool {
    bits[i / 64] & bit64(i % 64) != 0
}

#[inline]
fn set(bits: &mut [u64; 64], i: usize) {
    bits[i / 64] |= bit64(i % 64);
}

#[inline]
fn coords(i: usize) -> (usize, usize, usize) {
    (i & 15, (i / 256) & 15, (i / 16) & 15)
}

#[inline]
fn edge_faces(i: usize) -> u8 {
    let (x, y, z) = coords(i);
    let mut f = 0u8;
    if y == 0 {
        f |= bit8(FACE_DOWN);
    } else if y == 15 {
        f |= bit8(FACE_UP);
    }
    if z == 0 {
        f |= bit8(FACE_NORTH);
    } else if z == 15 {
        f |= bit8(FACE_SOUTH);
    }
    if x == 0 {
        f |= bit8(FACE_WEST);
    } else if x == 15 {
        f |= bit8(FACE_EAST);
    }
    f
}

fn face_full(opaque: &[u64; 64]) -> u8 {
    let mut full = 0u8;
    for face in 0..6u32 {
        let all = (0..256usize).all(|k| {
            let (a, b) = (k % 16, k / 16);
            let i = match face {
                FACE_DOWN => a + b * 16,
                FACE_UP => 15 * 256 + a + b * 16,
                FACE_NORTH => a + b * 256,
                FACE_SOUTH => 15 * 16 + a + b * 256,
                FACE_WEST => a * 16 + b * 256,
                _ => 15 + a * 16 + b * 256,
            };
            is_set(opaque, i)
        });
        if all {
            full |= bit8(face);
        }
    }
    full
}

/// Compute the 36-bit face-to-face visibility mask from a 64-word bitset of
/// opaque blocks and its popcount.
pub fn compute_visibility_from_opaque(opaque: &[u64; 64], opaque_count: u32) -> u64 {
    if opaque_count < 256 {
        return VIS_ALL;
    }
    if opaque_count as usize == SECTION_VOLUME {
        return 0;
    }
    let mut visited = *opaque;
    let mut stack: Vec<u16> = Vec::with_capacity(SECTION_VOLUME);
    let mut vis = 0u64;
    for start in 0..SECTION_VOLUME {
        if is_set(&visited, start) || edge_faces(start) == 0 {
            continue;
        }
        set(&mut visited, start);
        stack.push(start as u16);
        let mut faces = 0u8;
        while let Some(i) = stack.pop() {
            let i = i as usize;
            faces |= edge_faces(i);
            let (x, y, z) = coords(i);
            let mut visit = |n: usize| {
                if !is_set(&visited, n) {
                    set(&mut visited, n);
                    stack.push(n as u16);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x < 15 {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - 256);
            }
            if y < 15 {
                visit(i + 256);
            }
            if z > 0 {
                visit(i - 16);
            }
            if z < 15 {
                visit(i + 16);
            }
        }
        for a in 0..6u32 {
            if faces & bit8(a) == 0 {
                continue;
            }
            for b in 0..6u32 {
                if faces & bit8(b) != 0 {
                    vis |= bit64((a + b * 6) as usize);
                }
            }
        }
    }
    vis
}

/// True when faces `a` and `b` see each other in `visibility`.
pub fn visible(visibility: u64, a: u32, b: u32) -> bool {
    visibility & bit64((a + b * 6) as usize) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section::block_index;

    const AIR: u32 = 0;
    const STONE: u32 = 1;
    const GLASS: u32 = 2;

    fn table() -> Vec<u8> {
        vec![FLAG_AIR, FLAG_OPAQUE, 0]
    }

    fn build(f: impl Fn(u32, u32, u32) -> u32) -> PackedSection {
        let mut s = Box::new([0u32; SECTION_VOLUME]);
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    s[block_index(x, y, z)] = f(x, y, z);
                }
            }
        }
        PackedSection::from_states(&s)
    }

    #[test]
    fn uniform_sections() {
        let air = compute(&PackedSection::single(AIR), &table());
        assert_eq!((air.air, air.opaque, air.visibility), (4096, 0, VIS_ALL));
        let stone = compute(&PackedSection::single(STONE), &table());
        assert_eq!((stone.opaque, stone.face_full, stone.visibility), (4096, 0x3f, 0));
    }

    #[test]
    fn horizontal_wall_splits_up_and_down() {
        let s = build(|_, y, _| if y == 8 { STONE } else if y == 3 { GLASS } else { AIR });
        let m = compute(&s, &table());
        assert_eq!(m.opaque, 256);
        assert_eq!(m.air, 4096 - 512);
        assert_eq!(m.face_full, 0);
        assert!(!visible(m.visibility, FACE_DOWN, FACE_UP));
        assert!(visible(m.visibility, FACE_DOWN, FACE_NORTH));
        assert!(visible(m.visibility, FACE_UP, FACE_EAST));
        assert!(visible(m.visibility, FACE_NORTH, FACE_SOUTH));
    }

    #[test]
    fn floor_marks_full_face_and_sparse_is_all_visible() {
        let floor = compute(&build(|_, y, _| if y == 0 { STONE } else { AIR }), &table());
        assert_eq!(floor.face_full, bit8(FACE_DOWN));
        // Exactly 256 opaque blocks on the floor: the down face is sealed off.
        assert!(!visible(floor.visibility, FACE_DOWN, FACE_UP));
        let sparse = compute(&build(|x, y, z| if (x + y + z) % 20 == 0 { STONE } else { AIR }), &table());
        assert!(sparse.opaque < 256);
        assert_eq!(sparse.visibility, VIS_ALL);
    }
}
