use criterion::{Criterion, criterion_group, criterion_main};
use pyrite_core::masks::{self, FLAG_AIR, FLAG_OPAQUE};
use pyrite_core::mesh::{
    LIGHT_GRID_LEN, MeshOut, MeshParams, MeshQuad, STATE_GRID_LEN, mesh_section, state_grid_idx,
};
use pyrite_core::model::{
    BLOCK_AIR, BLOCK_ALL_CUBIC_FACES, BLOCK_FAST_MESH, BLOCK_LIGHT_PERMEABLE,
    BLOCK_OCCLUDE_FACE_SHIFT, BLOCK_OPAQUE, BLOCK_USE_AO, BlockInfo, ModelQuad, ModelTable,
    ModelVariant,
};
use pyrite_core::wire::{BLOCK_MAX_INDIRECT_BITS, encode_container, parse_container};
use pyrite_core::{PackedSection, SECTION_VOLUME};
use std::hint::black_box;

fn sample_terrain() -> PackedSection {
    let mut s = Box::new([0u32; SECTION_VOLUME]);
    for (i, v) in s.iter_mut().enumerate() {
        let y = (i / 256) & 15;
        *v = if y < 8 {
            ((i * 7919) % 20) as u32 + 1
        } else if y == 8 {
            21
        } else {
            0
        };
    }
    PackedSection::from_states(&s)
}

fn terrain_models() -> ModelTable {
    let air = BlockInfo {
        flags: BLOCK_AIR | BLOCK_LIGHT_PERMEABLE,
        shade_brightness: 255,
        ..BlockInfo::default()
    };
    let occ_all = 0x3Fu16.wrapping_shl(BLOCK_OCCLUDE_FACE_SHIFT);
    let mut blocks = vec![air];
    let mut variants = Vec::new();
    let mut quads = Vec::new();
    for id in 1..=21u32 {
        let qstart = quads.len() as u32;
        for f in 0..6u8 {
            quads.push(ModelQuad {
                quad_handle: id * 6 + f as u32,
                cull_face: f,
                direction: f,
                shade_face: f,
                layer_and_flags: ModelQuad::pack_layer_flags(0, true, 0),
                tint_rgb: 0x00FF_FFFF,
            });
        }
        let vstart = variants.len() as u32;
        variants.push(ModelVariant { quad_start: qstart, quad_count: 6, weight: 1 });
        blocks.push(BlockInfo {
            variant_start: vstart,
            variant_count: 1,
            flags: BLOCK_OPAQUE | BLOCK_FAST_MESH | BLOCK_USE_AO | BLOCK_ALL_CUBIC_FACES | occ_all,
            shade_brightness: 51,
            total_weight: 1,
            ..BlockInfo::default()
        });
    }
    ModelTable::new(blocks, variants, quads).unwrap()
}

fn bench(c: &mut Criterion) {
    let s = sample_terrain();
    let wire = encode_container(&s, false);
    let mut flags = vec![FLAG_OPAQUE; 32];
    flags[0] = FLAG_AIR;
    let mut out = Box::new([0u32; SECTION_VOLUME]);

    c.bench_function("section_read_all", |b| {
        b.iter(|| (0..SECTION_VOLUME).map(|i| black_box(&s).get_index(i)).sum::<u32>())
    });
    c.bench_function("section_unpack_all", |b| {
        b.iter(|| black_box(&s).unpack_all(black_box(&mut out)))
    });
    c.bench_function("section_copy_validate", |b| {
        b.iter(|| PackedSection::new(s.bits(), black_box(s.palette()), black_box(s.data())))
    });
    c.bench_function("wire_parse_paletted", |b| {
        b.iter(|| parse_container(black_box(&wire), BLOCK_MAX_INDIRECT_BITS))
    });
    c.bench_function("masks_compute_terrain", |b| {
        b.iter(|| masks::compute(black_box(&s), black_box(&flags)))
    });

    // Build a realistic hilly surface section (lots of exposed faces).
    let models = terrain_models();
    let mut sg = Box::new([0u32; STATE_GRID_LEN]);
    let lg = Box::new([0xF0u8; LIGHT_GRID_LEN]);
    for gy in 0..20usize {
        for gz in 0..20usize {
            for gx in 0..20usize {
                let h = 6 + ((gx * 3 + gz * 5) % 7);
                if gy <= h {
                    sg[state_grid_idx(gx, gy, gz)] = if gy == h { 21 } else { ((gx + gz + gy) % 20) as u32 + 1 };
                }
            }
        }
    }
    let mut mq = vec![MeshQuad::default(); 8192];
    let mut mf = vec![0u16; 512];
    let mut me = vec![0u16; 512];
    let flat_params = MeshParams {
        section_x: 0,
        section_y: 0,
        section_z: 0,
        ambient_occlusion: false,
        cutout_leaves: true,
        cardinal_light: [0.5, 1.0, 0.8, 0.8, 0.6, 0.6],
    };
    let ao_params = MeshParams { ambient_occlusion: true, ..flat_params };

    c.bench_function("mesh_section_flat", |b| {
        b.iter(|| {
            mesh_section(
                black_box(&sg),
                black_box(&lg),
                black_box(&models),
                black_box(&flat_params),
                &mut MeshOut { quads: &mut mq, fallbacks: &mut mf, entities: &mut me },
            )
        })
    });
    c.bench_function("mesh_section_ao", |b| {
        b.iter(|| {
            mesh_section(
                black_box(&sg),
                black_box(&lg),
                black_box(&models),
                black_box(&ao_params),
                &mut MeshOut { quads: &mut mq, fallbacks: &mut mf, entities: &mut me },
            )
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
