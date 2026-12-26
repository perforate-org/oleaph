//! What it costs to make a 1 MiB chunk into pieces, and to make it again
//! with as many missing as the code spares, beside the chunk's hash, which
//! every put and read counts too, and `reed-solomon-simd`.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use oleaph_pieces::{Code, Index};

const CHUNK: usize = 1 << 20;

fn pieces(criterion: &mut Criterion) {
    let chunk: Vec<u8> = (0..CHUNK)
        .map(|at| u8::try_from(at % 251).unwrap_or_default())
        .collect();
    let mut group = criterion.benchmark_group("chunk");
    let _: &mut _ = group.throughput(Throughput::Bytes(1 << 20));
    let _: &mut _ = group.bench_function("hash", |bench| {
        bench.iter(|| blake3::hash(black_box(&chunk)));
    });
    for (data, spare) in [(4, 2), (6, 3), (10, 4), (8, 5), (26, 14)] {
        let Some(code) = Code::new(data, spare) else {
            continue;
        };
        let _: &mut _ = group.bench_function(format!("split {code}"), |bench| {
            bench.iter(|| code.split(black_box(&chunk)));
        });
        let split = code.split(&chunk);
        let of = |from: u8| -> Vec<(Index, &[u8])> {
            let all = code.indexes().zip(split.iter().map(Vec::as_slice));
            all.skip(usize::from(from))
                .take(usize::from(data))
                .collect()
        };
        let (whole, worst) = (of(0), of(spare));
        let _: &mut _ = group.bench_function(format!("join {code}"), |bench| {
            bench.iter(|| code.join(black_box(&whole), CHUNK));
        });
        let _: &mut _ = group.bench_function(format!("join {code}, {spare} missing"), |bench| {
            bench.iter(|| code.join(black_box(&worst), CHUNK));
        });
        theirs(&mut group, code, &chunk);
    }
    group.finish();
}

/// The same with `reed-solomon-simd`, whose pieces are of an even length.
fn theirs(
    group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    code: Code,
    chunk: &[u8],
) {
    let (data, spare) = (usize::from(code.data()), usize::from(code.spare()));
    let len = code.piece_len(CHUNK).next_multiple_of(64);
    let mut padded = chunk.to_vec();
    padded.resize(len.saturating_mul(data), 0);
    let cuts: Vec<&[u8]> = padded.chunks(len).collect();
    let _: &mut _ = group.bench_function(format!("split {code}, reed-solomon-simd"), |bench| {
        bench.iter(|| reed_solomon_simd::encode(data, spare, black_box(&cuts)));
    });
    let spares = reed_solomon_simd::encode(data, spare, &cuts).unwrap_or_default();
    let _: &mut _ = group.bench_function(
        format!("join {code}, {spare} missing, reed-solomon-simd"),
        |bench| {
            bench.iter(|| {
                let there = cuts.iter().enumerate().skip(spare);
                reed_solomon_simd::decode(data, spare, there, spares.iter().enumerate())
            });
        },
    );
}

criterion_group!(benches, pieces);
criterion_main!(benches);
