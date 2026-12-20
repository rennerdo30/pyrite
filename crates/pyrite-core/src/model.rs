//! Version-independent baked block-state model table for meshing.
//!
//! Rust never inspects game model objects or vertex formats. Java flattens each
//! eligible block state into `BlockInfo` -> `ModelVariant` -> `ModelQuad` where
//! every quad carries an opaque `quad_handle` indexing Java's baked-quad array.

/// Face order shared across `pyrite-core`: down, up, north, south, west, east.
pub const FACE_DOWN: u8 = 0;
pub const FACE_UP: u8 = 1;
pub const FACE_NORTH: u8 = 2;
pub const FACE_SOUTH: u8 = 3;
pub const FACE_WEST: u8 = 4;
pub const FACE_EAST: u8 = 5;
/// Sentinel meaning "no face" (unculled quad or unshaded quad).
pub const FACE_NONE: u8 = 6;

/// `BlockInfo::flags` bits.
pub const BLOCK_AIR: u16 = 1;
pub const BLOCK_OPAQUE: u16 = 1 << 1;
pub const BLOCK_FAST_MESH: u16 = 1 << 2;
pub const BLOCK_USE_AO: u16 = 1 << 3;
pub const BLOCK_EMISSIVE: u16 = 1 << 4;
pub const BLOCK_LIGHT_PERMEABLE: u16 = 1 << 5;
/// 6 bits starting at bit 6: bit `6 + face` set when that face is a full occluder.
pub const BLOCK_OCCLUDE_FACE_SHIFT: u32 = 6;
/// Forces all quads of this block onto layer 0 (solid) when `cutout_leaves` is false,
/// and enables self-culling among blocks sharing this flag when `cutout_leaves` is false.
pub const BLOCK_FORCE_OPAQUE_LAYER: u16 = 1 << 12;
pub const BLOCK_HAS_ENTITY: u16 = 1 << 13;
/// Every quad in every variant of this state is a full axis-aligned unit-cube face,
/// so Rust can run exact smooth AO with no partial-face weighting.
pub const BLOCK_ALL_CUBIC_FACES: u16 = 1 << 14;

/// Sentinel high byte in `ModelQuad::tint_rgb` indicating Java must evaluate
/// biome tint index `tint_rgb & 0x00FF_FFFF` for surviving visible quads only.
pub const TINT_DYNAMIC_MASK: u32 = 0xFF00_0000;

/// Per-block-state metadata exported once per model reload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockInfo {
    pub variant_start: u32,
    pub variant_count: u16,
    pub flags: u16,
    pub light_emission: u8,
    /// Quantized shade brightness: `255` = `1.0f`, `51` = `0.2f`.
    pub shade_brightness: u8,
    /// Non-zero id shared by blocks that skip faces against each other (glass, ice).
    pub skip_group: u16,
    pub total_weight: u32,
}

const _: () = assert!(size_of::<BlockInfo>() == 16);

/// One selectable model variant for a block state.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelVariant {
    pub quad_start: u32,
    pub quad_count: u16,
    pub weight: u16,
}

const _: () = assert!(size_of::<ModelVariant>() == 8);

/// One baked quad reference.
///
/// `layer_and_flags`: bits 0..1 = layer (0 solid, 1 cutout, 2 translucent);
/// bit 2 = `is_cubic_face`; bits 3..6 = `quad_light_emission` (0..=15).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelQuad {
    pub quad_handle: u32,
    pub cull_face: u8,
    pub direction: u8,
    pub shade_face: u8,
    pub layer_and_flags: u8,
    /// Constant `0x00RRGGBB` color, or `0xFF00_0000 | tint_index` for biome tint.
    pub tint_rgb: u32,
}

const _: () = assert!(size_of::<ModelQuad>() == 12);

impl ModelQuad {
    #[inline]
    pub const fn pack_layer_flags(layer: u8, cubic_face: bool, light_emission: u8) -> u8 {
        (layer & 3) | ((cubic_face as u8) << 2) | ((light_emission & 15) << 3)
    }

    #[inline]
    pub const fn layer(self) -> u8 {
        self.layer_and_flags & 3
    }

    #[inline]
    pub const fn is_cubic_face(self) -> bool {
        (self.layer_and_flags & 4) != 0
    }

    #[inline]
    pub const fn light_emission(self) -> u8 {
        (self.layer_and_flags >> 3) & 15
    }
}

/// Validated, immutable model table shared across all meshing threads.
#[derive(Debug)]
pub struct ModelTable {
    blocks: Box<[BlockInfo]>,
    variants: Box<[ModelVariant]>,
    quads: Box<[ModelQuad]>,
    fallback_air: BlockInfo,
}

impl ModelTable {
    /// Returns `None` if any range or face index is out of bounds.
    pub fn new(blocks: Vec<BlockInfo>, variants: Vec<ModelVariant>, quads: Vec<ModelQuad>) -> Option<Self> {
        let vlen = variants.len();
        let qlen = quads.len();
        for b in &blocks {
            if b.flags & BLOCK_FAST_MESH != 0 {
                let v_end = (b.variant_start as usize).checked_add(b.variant_count as usize)?;
                if b.variant_count == 0 || v_end > vlen {
                    return None;
                }
                let mut weight_sum = 0u64;
                for v in &variants[b.variant_start as usize..v_end] {
                    let q_end = (v.quad_start as usize).checked_add(v.quad_count as usize)?;
                    if q_end > qlen {
                        return None;
                    }
                    weight_sum += v.weight as u64;
                    for q in &quads[v.quad_start as usize..q_end] {
                        if q.cull_face > FACE_NONE || q.direction >= FACE_NONE || q.shade_face > FACE_NONE {
                            return None;
                        }
                    }
                }
                if b.variant_count > 1 && (b.total_weight == 0 || weight_sum != b.total_weight as u64) {
                    return None;
                }
            }
        }
        Some(Self {
            blocks: blocks.into_boxed_slice(),
            variants: variants.into_boxed_slice(),
            quads: quads.into_boxed_slice(),
            fallback_air: BlockInfo {
                flags: BLOCK_AIR | BLOCK_LIGHT_PERMEABLE,
                shade_brightness: 255,
                ..BlockInfo::default()
            },
        })
    }

    #[inline]
    pub fn block(&self, state_id: u32) -> &BlockInfo {
        self.blocks.get(state_id as usize).unwrap_or(&self.fallback_air)
    }

    #[inline]
    pub fn variants_of(&self, info: &BlockInfo) -> &[ModelVariant] {
        let s = info.variant_start as usize;
        &self.variants[s..s + info.variant_count as usize]
    }

    #[inline]
    pub fn quads_of(&self, variant: &ModelVariant) -> &[ModelQuad] {
        let s = variant.quad_start as usize;
        &self.quads[s..s + variant.quad_count as usize]
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

/// Exact match for `Mth.getSeed(int x, int y, int z)`.
#[inline]
pub fn block_seed(x: i32, y: i32, z: i32) -> i64 {
    let mut l = (x.wrapping_mul(3_129_871) as i64) ^ ((z as i64).wrapping_mul(116_129_781)) ^ (y as i64);
    l = l.wrapping_mul(l).wrapping_mul(42_317_861).wrapping_add(l.wrapping_mul(11));
    l >> 16
}

/// Exact match for Java `SingleThreadedRandomSource(seed).nextInt(bound)`.
#[inline]
fn java_next_int(seed: i64, bound: u32) -> u32 {
    const MULT: u64 = 25_214_903_917;
    const ADD: u64 = 11;
    const MASK48: u64 = (1u64 << 48) - 1;

    let mut s = ((seed as u64) ^ MULT) & MASK48;
    let mut next31 = || -> i32 {
        s = (s.wrapping_mul(MULT).wrapping_add(ADD)) & MASK48;
        (s >> 17) as i32
    };

    let b = bound as i32;
    if (b & (b - 1)) == 0 {
        return (((b as i64).wrapping_mul(next31() as i64)) >> 31) as u32;
    }
    loop {
        let bits = next31();
        let val = bits % b;
        if bits.wrapping_sub(val).wrapping_add(b - 1) >= 0 {
            return val as u32;
        }
    }
}

/// Picks the variant index matching vanilla's `WeightedVariants.collectParts`.
#[inline]
pub fn pick_variant(seed: i64, variants: &[ModelVariant], total_weight: u32) -> usize {
    if variants.len() <= 1 || total_weight == 0 {
        return 0;
    }
    let mut r = java_next_int(seed, total_weight) as i32;
    for (i, v) in variants.iter().enumerate() {
        r -= v.weight as i32;
        if r < 0 {
            return i;
        }
    }
    variants.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_matches_java_formula() {
        // Compute with the exact 64-bit integer operations from Mth.getSeed.
        let s = block_seed(1, 2, 3);
        let mut l: i64 = (3_129_871i32 as i64) ^ (3i64 * 116_129_781i64) ^ 2i64;
        l = l.wrapping_mul(l).wrapping_mul(42_317_861).wrapping_add(l.wrapping_mul(11));
        assert_eq!(s, l >> 16);
        assert_ne!(block_seed(0, 0, 0), block_seed(1, 0, 0));
    }

    #[test]
    fn pick_variant_respects_weights_and_bounds() {
        let vars = [
            ModelVariant { quad_start: 0, quad_count: 1, weight: 3 },
            ModelVariant { quad_start: 1, quad_count: 1, weight: 1 },
            ModelVariant { quad_start: 2, quad_count: 1, weight: 5 },
        ];
        let mut hits = [0u32; 3];
        for x in 0..900 {
            let idx = pick_variant(block_seed(x, 64, -x), &vars, 9);
            hits[idx] += 1;
        }
        assert!(hits[0] > 150 && hits[1] > 40 && hits[2] > 350, "hits={hits:?}");
    }

    #[test]
    fn table_validates_bounds() {
        assert!(ModelTable::new(vec![], vec![], vec![]).is_some());
        let bad = BlockInfo {
            variant_start: 0,
            variant_count: 1,
            flags: BLOCK_FAST_MESH,
            ..BlockInfo::default()
        };
        assert!(ModelTable::new(vec![bad], vec![], vec![]).is_none());
    }
}
