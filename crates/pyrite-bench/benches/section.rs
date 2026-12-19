use criterion::{Criterion, criterion_group, criterion_main};
use pyrite_core::{PackedSection, SECTION_VOLUME};
use std::hint::black_box;

fn sample() -> PackedSection {
    let mut s = Box::new([0u32; SECTION_VOLUME]);
    for (i, v) in s.iter_mut().enumerate() {
        *v = ((i * 7919) % 37) as u32 + 1;
    }
    PackedSection::from_states(&s)
}

fn bench(c: &mut Criterion) {
    let s = sample();
    c.bench_function("section_read_all", |b| {
        b.iter(|| (0..SECTION_VOLUME).map(|i| black_box(&s).get_index(i)).sum::<u32>())
    });
    c.bench_function("section_copy_validate", |b| {
        b.iter(|| PackedSection::new(s.bits(), black_box(s.palette()), black_box(&vec![0u64; 683])))
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
