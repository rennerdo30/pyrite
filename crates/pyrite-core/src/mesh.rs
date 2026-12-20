//! Version-neutral 16x16x16 chunk section mesher.
//!
//! Unpacks a 20x20x20 state neighborhood (2-block border so AO permeability
//! checks are exact at section edges) and an 18x18x18 light neighborhood,
//! performs face culling, deterministic variant picking, flat or full-cube
//! smooth AO lighting, visibility graph resolution, and emits compact
//! 32-byte `MeshQuad` records with opaque handles for Java to encode.

use crate::masks::{VIS_ALL, compute_visibility_from_opaque};
use crate::model::{
    BLOCK_AIR, BLOCK_ALL_CUBIC_FACES, BLOCK_EMISSIVE, BLOCK_FAST_MESH, BLOCK_FORCE_OPAQUE_LAYER,
    BLOCK_HAS_ENTITY, BLOCK_LIGHT_PERMEABLE, BLOCK_OCCLUDE_FACE_SHIFT, BLOCK_OPAQUE, BLOCK_USE_AO,
    FACE_DOWN, FACE_EAST, FACE_NONE, FACE_NORTH, FACE_SOUTH, FACE_UP, FACE_WEST, ModelTable,
    block_seed, pick_variant,
};
use crate::section::{BlockStateId, SECTION_VOLUME};

/// Padded state grid side (`-2..=17`).
pub const STATE_SIDE: usize = 20;
/// Number of entries in the padded state grid.
pub const STATE_GRID_LEN: usize = STATE_SIDE * STATE_SIDE * STATE_SIDE;
/// Padded light grid side (`-1..=16`).
pub const LIGHT_SIDE: usize = 18;
/// Number of entries in the padded light grid.
pub const LIGHT_GRID_LEN: usize = LIGHT_SIDE * LIGHT_SIDE * LIGHT_SIDE;

const FULL_BRIGHT: u32 = 0x00F0_00F0;

/// One 16x16x16 light section (block or sky), uniform or 2048-byte nibble array.
#[derive(Clone, Copy)]
pub enum LightSectionRef<'a> {
    Uniform(u8),
    Nibbles(&'a [u8; 2048]),
}

impl<'a> LightSectionRef<'a> {
    #[inline]
    pub fn get(self, x: usize, y: usize, z: usize) -> u8 {
        match self {
            LightSectionRef::Uniform(v) => v & 15,
            LightSectionRef::Nibbles(data) => {
                let idx = y * 256 + z * 16 + x;
                let byte = data[idx >> 1];
                (byte >> ((idx & 1) * 4)) & 15
            }
        }
    }
}

/// Parameters for one section mesh job.
#[derive(Clone, Copy, Debug)]
pub struct MeshParams {
    pub section_x: i32,
    pub section_y: i32,
    pub section_z: i32,
    pub ambient_occlusion: bool,
    pub cutout_leaves: bool,
    /// Directional shade multipliers in face order: down, up, north, south, west, east.
    pub cardinal_light: [f32; 6],
}

/// One visible, culled, lit quad emitted by Rust.
///
/// `pos_and_layer`: `x | (y << 4) | (z << 8) | (layer << 12)`.
/// `brightness`: 4 per-vertex 8-bit brightness values (`v0` in low byte).
/// `light_packed`: 4 per-vertex 16-bit light entries (`(block_smooth & 0xFF) | ((sky_smooth & 0xFF) << 8)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshQuad {
    pub pos_and_layer: u32,
    pub quad_handle: u32,
    pub state_id: u32,
    pub color_rgb: u32,
    pub brightness: u32,
    pub light_packed: u64,
}

const _: () = assert!(size_of::<MeshQuad>() == 32);

/// Result summary written by [`mesh_section`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshStats {
    pub quad_count: u32,
    pub fallback_count: u32,
    pub entity_count: u32,
    pub overflowed: bool,
    pub visibility: u64,
}

/// Scratch buffers owned by the caller (e.g. a thread-local pool).
pub struct MeshOut<'a> {
    pub quads: &'a mut [MeshQuad],
    pub fallbacks: &'a mut [u16],
    pub entities: &'a mut [u16],
}

#[inline]
pub const fn state_grid_idx(x: usize, y: usize, z: usize) -> usize {
    y * (STATE_SIDE * STATE_SIDE) + z * STATE_SIDE + x
}

#[inline]
pub const fn light_grid_idx(x: usize, y: usize, z: usize) -> usize {
    y * (LIGHT_SIDE * LIGHT_SIDE) + z * LIGHT_SIDE + x
}

/// Populate the 18x18x18 light grid from 27 block + 27 sky light sections.
/// Index into `layers` is `(dy + 1) * 9 + (dz + 1) * 3 + (dx + 1)` with `dx, dy, dz in -1..=1`.
pub fn fill_light_grid(
    block_layers: &[LightSectionRef<'_>; 27],
    sky_layers: &[LightSectionRef<'_>; 27],
    out: &mut [u8; LIGHT_GRID_LEN],
) {
    for ly in 0..LIGHT_SIDE {
        let (sy, by) = section_and_local(ly);
        for lz in 0..LIGHT_SIDE {
            let (sz, bz) = section_and_local(lz);
            for lx in 0..LIGHT_SIDE {
                let (sx, bx) = section_and_local(lx);
                let li = sy * 9 + sz * 3 + sx;
                let b = block_layers[li].get(bx, by, bz);
                let s = sky_layers[li].get(bx, by, bz);
                out[light_grid_idx(lx, ly, lz)] = b | s.wrapping_shl(4);
            }
        }
    }
}

#[inline]
const fn section_and_local(coord: usize) -> (usize, usize) {
    if coord == 0 {
        (0, 15)
    } else if coord == 17 {
        (2, 0)
    } else {
        (1, coord - 1)
    }
}

/// Face offsets in `state_grid` coordinates (`dx, dy, dz`).
const DIR_OFF: [(isize, isize, isize); 6] = [
    (0, -1, 0), // DOWN
    (0, 1, 0),  // UP
    (0, 0, -1), // NORTH
    (0, 0, 1),  // SOUTH
    (-1, 0, 0), // WEST
    (1, 0, 0),  // EAST
];

/// Linear strides inside `state_grid` matching `DIR_OFF`.
const STATE_STRIDE: [isize; 6] = [
    -((STATE_SIDE * STATE_SIDE) as isize),
    (STATE_SIDE * STATE_SIDE) as isize,
    -(STATE_SIDE as isize),
    STATE_SIDE as isize,
    -1,
    1,
];

/// `AdjacencyInfo.corners` verified from MC `BlockModelLighter`.
const ADJ_CORNERS: [[usize; 4]; 6] = [
    [FACE_WEST as usize, FACE_EAST as usize, FACE_NORTH as usize, FACE_SOUTH as usize], // DOWN
    [FACE_EAST as usize, FACE_WEST as usize, FACE_NORTH as usize, FACE_SOUTH as usize], // UP
    [FACE_UP as usize, FACE_DOWN as usize, FACE_EAST as usize, FACE_WEST as usize],     // NORTH
    [FACE_WEST as usize, FACE_EAST as usize, FACE_DOWN as usize, FACE_UP as usize],     // SOUTH
    [FACE_UP as usize, FACE_DOWN as usize, FACE_NORTH as usize, FACE_SOUTH as usize],   // WEST
    [FACE_DOWN as usize, FACE_UP as usize, FACE_NORTH as usize, FACE_SOUTH as usize],   // EAST
];

/// `AmbientVertexRemap` verified from MC `BlockModelLighter`.
const AMBIENT_REMAP: [[usize; 4]; 6] = [
    [0, 1, 2, 3], // DOWN
    [2, 3, 0, 1], // UP
    [3, 0, 1, 2], // NORTH
    [0, 1, 2, 3], // SOUTH
    [3, 0, 1, 2], // WEST
    [1, 2, 3, 0], // EAST
];

#[inline]
const fn opposite_face(f: u8) -> u8 {
    f ^ 1
}

#[inline]
fn as_8bit(v: f32) -> i32 {
    (v * 255.0).floor() as i32
}

#[inline]
fn light_coords_for_block(
    light_grid: &[u8; LIGHT_GRID_LEN],
    bi: &crate::model::BlockInfo,
    gx: usize,
    gy: usize,
    gz: usize,
) -> u32 {
    if bi.flags & BLOCK_EMISSIVE != 0 {
        return FULL_BRIGHT;
    }
    let packed = light_grid[light_grid_idx(gx - 1, gy - 1, gz - 1)];
    let b = (packed & 15).max(bi.light_emission) as u32;
    let s = ((packed >> 4) & 15) as u32;
    b.wrapping_shl(4) | s.wrapping_shl(20)
}

#[inline]
fn light_coords_at(state_grid: &[BlockStateId; STATE_GRID_LEN], light_grid: &[u8; LIGHT_GRID_LEN], models: &ModelTable, gx: usize, gy: usize, gz: usize) -> u32 {
    let st = state_grid[state_grid_idx(gx, gy, gz)];
    light_coords_for_block(light_grid, models.block(st), gx, gy, gz)
}

#[inline]
fn light_coords_with_emission(lc: u32, emission: u8) -> u32 {
    if emission == 0 {
        return lc;
    }
    let em = emission as u32;
    let b = ((lc >> 4) & 15).max(em);
    let s = ((lc >> 20) & 15).max(em);
    b.wrapping_shl(4) | s.wrapping_shl(20)
}

#[inline]
fn compress_light(lc: u32) -> u16 {
    ((lc & 0xFF) | ((lc >> 8) & 0xFF00)) as u16
}

/// Exact match for `LightCoordsUtil.smoothBlend(int, int, int, int)`.
#[inline]
fn smooth_blend(mut a: u32, mut b: u32, mut c: u32, d: u32) -> u32 {
    let d_sky = (d >> 20) & 15;
    let d_blk = (d >> 4) & 15;
    if d_sky > 2 || d_blk > 2 {
        let d_sky_byte = d & 0x00FF_0000;
        if a == 0 {
            a = d;
        } else if ((a >> 20) & 15) == 0 {
            a |= d_sky_byte;
        }
        if b == 0 {
            b = d;
        } else if ((b >> 20) & 15) == 0 {
            b |= d_sky_byte;
        }
        if c == 0 {
            c = d;
        } else if ((c >> 20) & 15) == 0 {
            c |= d_sky_byte;
        }
    }
    (a.wrapping_add(b).wrapping_add(c).wrapping_add(d) >> 2) & 0x00FF_00FF
}

#[inline]
fn shade_brightness_at(state_grid: &[BlockStateId; STATE_GRID_LEN], models: &ModelTable, idx: usize) -> f32 {
    models.block(state_grid[idx]).shade_brightness as f32 / 255.0
}

#[inline]
fn is_light_permeable(state_grid: &[BlockStateId; STATE_GRID_LEN], models: &ModelTable, idx: usize) -> bool {
    (models.block(state_grid[idx]).flags & BLOCK_LIGHT_PERMEABLE) != 0
}

/// Mesh one 16x16x16 section from its padded state & light neighborhoods.
pub fn mesh_section(
    state_grid: &[BlockStateId; STATE_GRID_LEN],
    light_grid: &[u8; LIGHT_GRID_LEN],
    models: &ModelTable,
    params: &MeshParams,
    out: &mut MeshOut<'_>,
) -> MeshStats {
    let mut opaque_bits = [0u64; SECTION_VOLUME / 64];
    let mut opaque_count = 0u32;
    let mut q_count = 0u32;
    let mut f_count = 0u32;
    let mut e_count = 0u32;
    let mut overflowed = false;

    let origin_x = params.section_x.wrapping_mul(16);
    let origin_y = params.section_y.wrapping_mul(16);
    let origin_z = params.section_z.wrapping_mul(16);

    for y in 0..16usize {
        let gy = y + 2;
        for z in 0..16usize {
            let gz = z + 2;
            let row_base = state_grid_idx(2, gy, gz);
            for x in 0..16usize {
                let gx = x + 2;
                let s_idx = row_base + x;
                let state_id = state_grid[s_idx];
                let bi = models.block(state_id);
                if (bi.flags & BLOCK_AIR) != 0 {
                    continue;
                }
                let local_idx = y * 256 + z * 16 + x;
                if (bi.flags & BLOCK_OPAQUE) != 0 {
                    opaque_bits[local_idx / 64] |= 1u64.wrapping_shl((local_idx & 63) as u32);
                    opaque_count += 1;
                }
                if (bi.flags & BLOCK_HAS_ENTITY) != 0 {
                    if (e_count as usize) < out.entities.len() {
                        out.entities[e_count as usize] = local_idx as u16;
                    } else {
                        overflowed = true;
                    }
                    e_count += 1;
                }

                let fast_ok = (bi.flags & BLOCK_FAST_MESH) != 0
                    && (!params.ambient_occlusion
                        || (bi.flags & BLOCK_USE_AO) == 0
                        || (bi.flags & BLOCK_ALL_CUBIC_FACES) != 0);
                if !fast_ok {
                    if (f_count as usize) < out.fallbacks.len() {
                        out.fallbacks[f_count as usize] = local_idx as u16;
                    } else {
                        overflowed = true;
                    }
                    f_count += 1;
                    continue;
                }

                let variants = models.variants_of(bi);
                let variant = if variants.len() == 1 {
                    &variants[0]
                } else {
                    let seed = block_seed(origin_x.wrapping_add(x as i32), origin_y.wrapping_add(y as i32), origin_z.wrapping_add(z as i32));
                    &variants[pick_variant(seed, variants, bi.total_weight)]
                };

                let force_opaque_layer = !params.cutout_leaves && (bi.flags & BLOCK_FORCE_OPAQUE_LAYER) != 0;
                let ao_block = params.ambient_occlusion && (bi.flags & BLOCK_USE_AO) != 0;

                for q in models.quads_of(variant) {
                    if q.cull_face < FACE_NONE {
                        let n_idx = (s_idx as isize + STATE_STRIDE[q.cull_face as usize]) as usize;
                        let nbi = models.block(state_grid[n_idx]);
                        let opp = opposite_face(q.cull_face);
                        let occluded = ((nbi.flags >> (BLOCK_OCCLUDE_FACE_SHIFT + opp as u32)) & 1) != 0;
                        let skip_same = bi.skip_group != 0 && bi.skip_group == nbi.skip_group;
                        let skip_leaves = force_opaque_layer && (nbi.flags & BLOCK_FORCE_OPAQUE_LAYER) != 0;
                        if occluded || skip_same || skip_leaves {
                            continue;
                        }
                    }

                    let layer = if force_opaque_layer { 0 } else { q.layer() } as u32;
                    let dir_bright = if q.shade_face < FACE_NONE {
                        params.cardinal_light[q.shade_face as usize]
                    } else {
                        1.0
                    };
                    let quad_em = q.light_emission();

                    let (brightness, light_packed) = if ao_block && q.is_cubic_face() {
                        let d = q.direction as usize;
                        let (dx, dy, dz) = DIR_OFF[d];
                        let bx = (gx as isize + dx) as usize;
                        let by = (gy as isize + dy) as usize;
                        let bz = (gz as isize + dz) as usize;
                        let base_idx = state_grid_idx(bx, by, bz);
                        let base_stride = STATE_STRIDE[d];

                        let corners = ADJ_CORNERS[d];
                        let mut b_c = [0.0f32; 4];
                        let mut lc_c = [0u32; 4];
                        let mut perm = [false; 4];
                        for i in 0..4 {
                            let c_dir = corners[i];
                            let (cdx, cdy, cdz) = DIR_OFF[c_dir];
                            let cx = (bx as isize + cdx) as usize;
                            let cy = (by as isize + cdy) as usize;
                            let cz = (bz as isize + cdz) as usize;
                            let c_idx = state_grid_idx(cx, cy, cz);
                            b_c[i] = shade_brightness_at(state_grid, models, c_idx);
                            lc_c[i] = light_coords_at(state_grid, light_grid, models, cx, cy, cz);
                            perm[i] = is_light_permeable(state_grid, models, (c_idx as isize + base_stride) as usize);
                        }

                        let sample_diag = |ca: usize, cb: usize| -> (f32, u32) {
                            if perm[ca] || perm[cb] {
                                let (dx0, dy0, dz0) = DIR_OFF[corners[ca]];
                                let (dx1, dy1, dz1) = DIR_OFF[corners[cb]];
                                let tx = (bx as isize + dx0 + dx1) as usize;
                                let ty = (by as isize + dy0 + dy1) as usize;
                                let tz = (bz as isize + dz0 + dz1) as usize;
                                let t_idx = state_grid_idx(tx, ty, tz);
                                (
                                    shade_brightness_at(state_grid, models, t_idx),
                                    light_coords_at(state_grid, light_grid, models, tx, ty, tz),
                                )
                            } else {
                                (b_c[0], lc_c[0])
                            }
                        };

                        let (b02, lc02) = sample_diag(0, 2);
                        let (b03, lc03) = sample_diag(0, 3);
                        let (b12, lc12) = sample_diag(1, 2);
                        let (b13, lc13) = sample_diag(1, 3);

                        let center_lc = light_coords_at(state_grid, light_grid, models, bx, by, bz);
                        let center_b = shade_brightness_at(state_grid, models, base_idx);

                        let raw_b = [
                            (b_c[3] + b_c[0] + b03 + center_b) * 0.25,
                            (b_c[2] + b_c[0] + b02 + center_b) * 0.25,
                            (b_c[2] + b_c[1] + b12 + center_b) * 0.25,
                            (b_c[3] + b_c[1] + b13 + center_b) * 0.25,
                        ];
                        let raw_lc = [
                            smooth_blend(lc_c[3], lc_c[0], lc03, center_lc),
                            smooth_blend(lc_c[2], lc_c[0], lc02, center_lc),
                            smooth_blend(lc_c[2], lc_c[1], lc12, center_lc),
                            smooth_blend(lc_c[3], lc_c[1], lc13, center_lc),
                        ];

                        let remap = AMBIENT_REMAP[d];
                        let mut pb = 0u32;
                        let mut pl = 0u64;
                        for v in 0..4 {
                            let rv = remap[v];
                            let b_byte = ((as_8bit(raw_b[v]) as f32 * dir_bright) as i32).clamp(0, 255) as u32;
                            pb |= b_byte.wrapping_shl((rv * 8) as u32);
                            let lc = light_coords_with_emission(raw_lc[v], quad_em);
                            pl |= (compress_light(lc) as u64).wrapping_shl((rv * 16) as u32);
                        }
                        (pb, pl)
                    } else {
                        // Matches BlockModelLighter.prepareQuadFlat: sample light at neighbor
                        // iff face is cubic, and apply the *self* block's emission/emissive flag.
                        let (sx, sy, sz) = if q.is_cubic_face() {
                            let (dx, dy, dz) = DIR_OFF[q.direction as usize];
                            ((gx as isize + dx) as usize, (gy as isize + dy) as usize, (gz as isize + dz) as usize)
                        } else {
                            (gx, gy, gz)
                        };
                        let lc = light_coords_with_emission(
                            light_coords_for_block(light_grid, bi, sx, sy, sz),
                            quad_em,
                        );
                        let cl = compress_light(lc) as u64;
                        let pl = cl | cl.wrapping_shl(16) | cl.wrapping_shl(32) | cl.wrapping_shl(48);
                        let b = as_8bit(dir_bright).clamp(0, 255) as u32;
                        let pb = b | b.wrapping_shl(8) | b.wrapping_shl(16) | b.wrapping_shl(24);
                        (pb, pl)
                    };

                    if (q_count as usize) < out.quads.len() {
                        out.quads[q_count as usize] = MeshQuad {
                            pos_and_layer: (x as u32) | (y as u32).wrapping_shl(4) | (z as u32).wrapping_shl(8) | layer.wrapping_shl(12),
                            quad_handle: q.quad_handle,
                            state_id,
                            color_rgb: q.tint_rgb,
                            brightness,
                            light_packed,
                        };
                    } else {
                        overflowed = true;
                    }
                    q_count += 1;
                }
            }
        }
    }

    let visibility = if opaque_count == 0 {
        VIS_ALL
    } else {
        compute_visibility_from_opaque(&opaque_bits, opaque_count)
    };

    MeshStats {
        quad_count: q_count,
        fallback_count: f_count,
        entity_count: e_count,
        overflowed,
        visibility,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BlockInfo, ModelQuad, ModelVariant};

    fn cube_models() -> ModelTable {
        // State 0: air; State 1: stone (full opaque cube); State 2: glass (skip_group=1)
        let air = BlockInfo {
            flags: BLOCK_AIR | BLOCK_LIGHT_PERMEABLE,
            shade_brightness: 255,
            ..BlockInfo::default()
        };
        let occ_all = 0x3Fu16.wrapping_shl(BLOCK_OCCLUDE_FACE_SHIFT);
        let stone = BlockInfo {
            variant_start: 0,
            variant_count: 1,
            flags: BLOCK_OPAQUE | BLOCK_FAST_MESH | BLOCK_USE_AO | BLOCK_ALL_CUBIC_FACES | occ_all,
            shade_brightness: 51,
            total_weight: 1,
            ..BlockInfo::default()
        };
        let glass = BlockInfo {
            variant_start: 1,
            variant_count: 1,
            flags: BLOCK_FAST_MESH | BLOCK_LIGHT_PERMEABLE | BLOCK_ALL_CUBIC_FACES,
            shade_brightness: 255,
            skip_group: 1,
            total_weight: 1,
            ..BlockInfo::default()
        };
        let mut quads = Vec::new();
        for f in 0..6u8 {
            quads.push(ModelQuad {
                quad_handle: f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: ModelQuad::pack_layer_flags(0, true, 0),
                tint_rgb: 0x00FF_FFFF,
            });
        }
        for f in 0..6u8 {
            quads.push(ModelQuad {
                quad_handle: 6 + f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: ModelQuad::pack_layer_flags(1, true, 0),
                tint_rgb: 0x00FF_FFFF,
            });
        }
        let variants = vec![
            ModelVariant { quad_start: 0, quad_count: 6, weight: 1 },
            ModelVariant { quad_start: 6, quad_count: 6, weight: 1 },
        ];
        ModelTable::new(vec![air, stone, glass], variants, quads).unwrap()
    }

    fn params(ao: bool) -> MeshParams {
        MeshParams {
            section_x: 0,
            section_y: 0,
            section_z: 0,
            ambient_occlusion: ao,
            cutout_leaves: true,
            cardinal_light: [0.5, 1.0, 0.8, 0.8, 0.6, 0.6],
        }
    }

    #[test]
    fn culls_neighbor_and_same_group_faces() {
        let models = cube_models();
        let mut sg = Box::new([0u32; STATE_GRID_LEN]);
        let lg = Box::new([0xF0u8; LIGHT_GRID_LEN]); // sky=15, block=0
        // Two adjacent stone blocks -> 10 faces; two adjacent glass blocks -> 10 faces.
        sg[state_grid_idx(5, 5, 5)] = 1;
        sg[state_grid_idx(6, 5, 5)] = 1;
        sg[state_grid_idx(10, 5, 5)] = 2;
        sg[state_grid_idx(11, 5, 5)] = 2;

        let mut quads = vec![MeshQuad::default(); 64];
        let mut fallbacks = vec![0u16; 16];
        let mut entities = vec![0u16; 16];
        let st = mesh_section(&sg, &lg, &models, &params(false), &mut MeshOut {
            quads: &mut quads,
            fallbacks: &mut fallbacks,
            entities: &mut entities,
        });
        assert!(!st.overflowed);
        assert_eq!(st.quad_count, 20);
        assert_eq!(st.fallback_count, 0);
        assert_eq!(st.visibility, VIS_ALL);
        // Full sky (15 << 4 = 0xF0) in high byte of each 16-bit vertex entry.
        assert_eq!(quads[0].light_packed, 0xF000_F000_F000_F000);
    }

    #[test]
    fn smooth_ao_darkens_concave_corner() {
        let models = cube_models();
        let mut sg = Box::new([0u32; STATE_GRID_LEN]);
        let lg = Box::new([0xF0u8; LIGHT_GRID_LEN]);
        // Floor stone at (5, 5, 5), wall stone rising at (4, 6, 5) to occlude the UP face's west edge.
        sg[state_grid_idx(5, 5, 5)] = 1;
        sg[state_grid_idx(4, 6, 5)] = 1;

        let mut quads = vec![MeshQuad::default(); 64];
        let mut fallbacks = vec![0u16; 16];
        let mut entities = vec![0u16; 16];
        let st = mesh_section(&sg, &lg, &models, &params(true), &mut MeshOut {
            quads: &mut quads,
            fallbacks: &mut fallbacks,
            entities: &mut entities,
        });
        // Find the UP face of (5, 5, 5) (world local 3, 3, 3).
        let up = quads[..st.quad_count as usize]
            .iter()
            .find(|q| q.quad_handle == FACE_UP as u32 && (q.pos_and_layer & 0xFFF) == (3 | (3 << 4) | (3 << 8)))
            .expect("missing UP face");
        let b = up.brightness.to_le_bytes();
        // West vertices must be darker than unoccluded east vertices (255).
        assert!(b.iter().any(|&v| v < 255), "expected AO darkening, got {b:?}");
        assert!(b.contains(&255), "expected bright opposite edge, got {b:?}");
    }

    #[test]
    fn overflow_flag_reports_needed_count() {
        let models = cube_models();
        let mut sg = Box::new([0u32; STATE_GRID_LEN]);
        let lg = Box::new([0xF0u8; LIGHT_GRID_LEN]);
        sg[state_grid_idx(5, 5, 5)] = 1;
        let mut quads = vec![MeshQuad::default(); 2];
        let mut fallbacks = vec![0u16; 1];
        let mut entities = vec![0u16; 1];
        let st = mesh_section(&sg, &lg, &models, &params(false), &mut MeshOut {
            quads: &mut quads,
            fallbacks: &mut fallbacks,
            entities: &mut entities,
        });
        assert!(st.overflowed);
        assert_eq!(st.quad_count, 6);
    }

    #[test]
    fn solid_section_visibility_is_zero() {
        let models = cube_models();
        let sg = Box::new([1u32; STATE_GRID_LEN]);
        let lg = Box::new([0u8; LIGHT_GRID_LEN]);
        let mut quads = vec![MeshQuad::default(); 8];
        let mut fallbacks = vec![0u16; 8];
        let mut entities = vec![0u16; 8];
        let st = mesh_section(&sg, &lg, &models, &params(false), &mut MeshOut {
            quads: &mut quads,
            fallbacks: &mut fallbacks,
            entities: &mut entities,
        });
        assert_eq!(st.quad_count, 0);
        assert_eq!(st.visibility, 0);
    }

    #[test]
    fn flat_lighting_uses_self_emission_not_neighbor() {
        let air = BlockInfo {
            flags: BLOCK_AIR | BLOCK_LIGHT_PERMEABLE,
            shade_brightness: 255,
            ..BlockInfo::default()
        };
        let flat_stone = BlockInfo {
            variant_start: 0,
            variant_count: 1,
            flags: BLOCK_FAST_MESH | BLOCK_ALL_CUBIC_FACES,
            shade_brightness: 51,
            total_weight: 1,
            ..BlockInfo::default()
        };
        let glowstone = BlockInfo {
            variant_start: 1,
            variant_count: 1,
            flags: BLOCK_OPAQUE | BLOCK_FAST_MESH | BLOCK_EMISSIVE | BLOCK_ALL_CUBIC_FACES,
            light_emission: 15,
            shade_brightness: 255,
            total_weight: 1,
            ..BlockInfo::default()
        };
        let mut quads = Vec::new();
        for f in 0..6u8 {
            quads.push(ModelQuad {
                quad_handle: f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: ModelQuad::pack_layer_flags(0, true, 0),
                tint_rgb: 0x00FF_FFFF,
            });
        }
        for f in 0..6u8 {
            quads.push(ModelQuad {
                quad_handle: 6 + f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: ModelQuad::pack_layer_flags(0, true, 0),
                tint_rgb: 0x00FF_FFFF,
            });
        }
        let vars = vec![
            ModelVariant { quad_start: 0, quad_count: 6, weight: 1 },
            ModelVariant { quad_start: 6, quad_count: 6, weight: 1 },
        ];
        let models = ModelTable::new(vec![air, flat_stone, glowstone], vars, quads).unwrap();
        let mut sg = Box::new([0u32; STATE_GRID_LEN]);
        let lg = Box::new([0u8; LIGHT_GRID_LEN]); // zero ambient light everywhere
        sg[state_grid_idx(5, 5, 5)] = 1; // flat stone at local (3, 3, 3)
        sg[state_grid_idx(6, 5, 5)] = 2; // emissive glowstone neighbor at local (4, 3, 3)

        let mut out_q = vec![MeshQuad::default(); 32];
        let mut fb = vec![0u16; 8];
        let mut be = vec![0u16; 8];
        let st = mesh_section(&sg, &lg, &models, &params(false), &mut MeshOut {
            quads: &mut out_q,
            fallbacks: &mut fb,
            entities: &mut be,
        });
        let stone_east = out_q[..st.quad_count as usize]
            .iter()
            .find(|q| q.state_id == 1 && q.quad_handle == FACE_EAST as u32)
            .expect("missing stone east face");
        // Must NOT inherit glowstone neighbor's FULL_BRIGHT.
        assert_eq!(stone_east.light_packed, 0);
        let glow_west = out_q[..st.quad_count as usize]
            .iter()
            .find(|q| q.state_id == 2 && q.quad_handle == (6 + FACE_WEST as u32))
            .expect("missing glowstone west face");
        // Glowstone keeps its own FULL_BRIGHT (0xF0F0 per vertex).
        assert_eq!(glow_west.light_packed, 0xF0F0_F0F0_F0F0_F0F0);
    }
}
