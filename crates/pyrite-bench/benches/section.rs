use criterion::{Criterion, criterion_group, criterion_main};
use pyrite_core::masks::{self, FLAG_AIR, FLAG_OPAQUE};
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
}

criterion_group!(benches, bench);
criterion_main!(benches);
