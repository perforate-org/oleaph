//! What the embedder costs natively, one text at a time on one core: a
//! short query, a passage of about 150 tokens alone and with its
//! late-interaction vectors (reduced to the head's cap of 128), and
//! reranking one stored passage against a query.
//!
//! Needs the `bekko-embedding-v1-a8m` image, as the tests marked `ignore`
//! do (`OLEAPH_INFER_EMBEDDER`, `OLEAPH_INFER_EMBEDDER_SHA256`); without
//! it the bench measures nothing.

use std::env;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use oleaph_infer::{Embedder, ModelFile};

const QUERY: &str = "神戸港が開港したのはいつ";

const PASSAGE: &str = "(神戸港) 「神戸」は当時、開港場一帯の村の名前でしかなかったが、公文書には、開港直後の1868年（慶応4年、明治元年）には「神戸港」の名称がすでに現れている。やがて外国人の手によって居留地ができ始め、西洋文化の入り口として発展して「神戸」の名が著名になっていった。1872年（明治5年）、和田岬に和田岬灯台が設置されて1892年（明治25年）に勅令により、旧生田川（現フラワーロード）河口から和田岬までの全体が「神戸港」となる。";

fn model() -> Option<Embedder> {
    let path = env::var("OLEAPH_INFER_EMBEDDER").ok()?;
    let digest = env::var("OLEAPH_INFER_EMBEDDER_SHA256")
        .ok()?
        .parse()
        .ok()?;
    Embedder::open(&ModelFile::new(path, digest)).ok()
}

fn embed(criterion: &mut Criterion) {
    let Some(model) = model() else {
        return;
    };
    let _query = criterion.bench_function("embed_query", |bench| {
        bench.iter(|| model.embed(black_box(QUERY)));
    });
    let _plain = criterion.bench_function("embed_passage", |bench| {
        bench.iter(|| model.embed(black_box(PASSAGE)));
    });
    let _passage = criterion.bench_function("passage_with_late", |bench| {
        bench.iter(|| model.passage(black_box(PASSAGE)));
    });
    let (Ok(query), Ok((_, stored))) = (model.query(QUERY), model.passage(PASSAGE)) else {
        return;
    };
    let _rerank = criterion.bench_function("rerank_one_passage", |bench| {
        bench.iter(|| model.rerank(black_box(&query), black_box(&stored)));
    });
}

criterion_group!(benches, embed);
criterion_main!(benches);
