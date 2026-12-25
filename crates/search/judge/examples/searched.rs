//! Measures a judged search end to end, as a node and its client run it:
//! a corpus indexed by Oleaph's own index (BM25 and the embedding model,
//! fused and reranked), each question's best passages found there, then
//! ordered by the judge. Prints nDCG@10 of the fast order and, given a
//! judge, of the judged order. On MIRACL-ja's pages and E1's 200
//! questions, glev's own search gave 0.519 fast and 0.725 judged.
//!
//! ```text
//! cargo run --release -p oleaph-judge --example searched -- \
//!     <corpus.jsonl> <questions.jsonl> <sha256>=<embedder.glevemb1> \
//!     [<host:port> <model> | --found <found.jsonl>]
//! ```
//!
//! With `--found` it writes what it found for each question in the form
//! `parity` reads, so that the judging can run later, elsewhere, on a
//! machine with the judge, without indexing there again.
//!
//! The corpus is BEIR's layout, one passage a line:
//! `{"_id": "..", "title": "..", "text": ".."}`; each is stored under its
//! id as `title`, a blank line, then `text`. The questions are
//! `export_flat.py`'s, as `parity` reads them: each question, its grades,
//! and glev's best passages, to count how many of them Oleaph finds too.
//! As a client does, the judge reads the best [`MOST_JUDGED`] passages,
//! and a document found twice counts once, where
//! it is first.
#![expect(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a measuring tool: nDCG is a ratio of sums of fractions, and it prints what it measured"
)]

use std::collections::BTreeSet;
use std::io::BufRead as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use measuring::{CUT, ndcg, read_asked};
use oleaph_index::{Embedded, Encoder, Hit, Index};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_judge::{Endpoint, Passage, judged};
use oleaph_storage::Version;
use serde_json::Value;

#[path = "shared/measuring.rs"]
mod measuring;

/// How long one question may take.
const PATIENCE: Duration = Duration::from_secs(300);

/// How many passages a judged search hands the judge, as a client does.
const MOST_JUDGED: usize = 50;

/// How many documents the index takes in at once.
const BATCH: usize = 16_384;

/// The document stored for one line of the corpus: its id, and its title
/// and text as one value.
fn document(line: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let value: Value = serde_json::from_str(line).ok()?;
    let id = value.get("_id")?.as_str()?;
    let text = value.get("text")?.as_str()?;
    let stored = match value.get("title").and_then(Value::as_str) {
        Some(title) if !title.is_empty() => format!("{title}\n\n{text}"),
        _ => text.to_owned(),
    };
    Some((id.as_bytes().to_vec(), stored.into_bytes()))
}

/// The index of every document in `corpus`.
fn indexed(corpus: &str, encoder: Encoder) -> Result<Index, Box<dyn std::error::Error>> {
    let index = Index::new(encoder);
    let reader = std::io::BufReader::new(std::fs::File::open(corpus)?);
    let (mut batch, mut at, mut documents) = (Vec::new(), 0_u64, 0_usize);
    let started = Instant::now();
    let mut lines = reader.lines();
    loop {
        let line = lines.next().transpose()?;
        if let Some(line) = &line {
            batch.push(document(line).ok_or("a line is not a document")?);
        }
        if batch.len() >= BATCH || (line.is_none() && !batch.is_empty()) {
            at = at.saturating_add(1);
            documents = documents.saturating_add(batch.len());
            let changes = std::mem::take(&mut batch)
                .into_iter()
                .map(|(key, value)| (key, Some(value)));
            let _applied = index.apply(Version::new(at), changes)?;
            index.tidy()?;
            while index.embed()? == Embedded::Some {}
            index.tidy()?;
            eprintln!(
                "indexed {documents} documents, {} passages, {:.0} s",
                index.len(),
                started.elapsed().as_secs_f64()
            );
        }
        if line.is_none() {
            return Ok(index);
        }
    }
}

/// The documents of `hits` in order, each once.
fn documents(hits: &[&Hit]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    hits.iter()
        .map(|hit| String::from_utf8_lossy(hit.key()).into_owned())
        .filter(|key| seen.insert(key.clone()))
        .collect()
}

/// Writes `question` with the passages `hits` found, as `parity` reads
/// them: each passage under its document's id, without a title, as a node
/// hands a judge its passages.
fn write_found(
    out: &mut impl std::io::Write,
    question: &measuring::Asked,
    hits: &[Hit],
) -> std::io::Result<()> {
    let passages: Vec<Value> = hits
        .iter()
        .map(|hit| {
            serde_json::json!({
                "id": String::from_utf8_lossy(hit.key()),
                "title": null,
                "text": hit.text(),
            })
        })
        .collect();
    let line = serde_json::json!({
        "question": question.text,
        "passages": passages,
        "grades": question.grades,
    });
    writeln!(out, "{line}")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(corpus), Some(questions), Some(model)) = (args.first(), args.get(1), args.get(2))
    else {
        return Err("usage: searched <corpus.jsonl> <questions.jsonl> <sha256>=<embedder> [<host:port> <model> | --found <found.jsonl>]".into());
    };
    let (digest, path) = model
        .split_once('=')
        .ok_or("the embedder is <sha256>=<path>")?;
    let embedder = Embedder::open(&ModelFile::new(path, digest.parse::<Digest>()?))?;
    let (endpoint, mut found_out) = match (args.get(3).map(String::as_str), args.get(4)) {
        (Some("--found"), Some(found)) => (
            None,
            Some(std::io::BufWriter::new(std::fs::File::create(found)?)),
        ),
        (Some(addr), Some(name)) => (
            Some(Endpoint::new(
                addr.parse::<SocketAddr>()?,
                name.clone(),
                PATIENCE,
            )),
            None,
        ),
        _ => (None, None),
    };
    let index = indexed(corpus, Encoder::Embedded(Arc::new(embedder)))?;
    let reader = std::io::BufReader::new(std::fs::File::open(questions)?);
    let (mut asked, mut failed, mut fast, mut judged_sum) = (0_u32, 0_u32, 0.0, 0.0);
    let (mut searching, mut judging) = (Duration::ZERO, Duration::ZERO);
    let mut shared = 0_usize;
    for line in reader.lines() {
        let question = read_asked(&line?).ok_or("a line is not a question")?;
        let searched_at = Instant::now();
        let hits = index.search(&question.text, MOST_JUDGED)?;
        searching = searching.saturating_add(searched_at.elapsed());
        let found: Vec<&Hit> = hits.iter().collect();
        asked = asked.saturating_add(1);
        if let Some(out) = &mut found_out {
            write_found(out, &question, &hits)?;
        }
        let searched = documents(&found);
        let searched: Vec<&str> = searched.iter().map(String::as_str).collect();
        fast += ndcg(&searched, &question.grades);
        let theirs: BTreeSet<&str> = question
            .passages
            .iter()
            .map(|(id, ..)| id.as_str())
            .collect();
        shared = shared.saturating_add(searched.iter().filter(|id| theirs.contains(*id)).count());
        let Some(endpoint) = &endpoint else {
            continue;
        };
        let passages: Vec<Passage<'_>> = hits
            .iter()
            .map(|hit| Passage::new(None, hit.text()))
            .collect();
        let judged_at = Instant::now();
        let Ok(order) = judged(endpoint, &question.text, &passages).await else {
            failed = failed.saturating_add(1);
            eprintln!("misjudged: {}", question.text);
            continue;
        };
        judging = judging.saturating_add(judged_at.elapsed());
        let placed: Vec<&Hit> = order.iter().filter_map(|j| hits.get(j.place)).collect();
        let ranked = documents(&placed);
        let ranked: Vec<&str> = ranked.iter().map(String::as_str).collect();
        judged_sum += ndcg(&ranked, &question.grades);
    }
    if let Some(out) = &mut found_out {
        std::io::Write::flush(out)?;
    }
    let count = f64::from(asked.max(1));
    print!(
        "questions {asked}  passages {}  nDCG@{CUT} fast {:.3}  {:.1} of glev's top {MOST_JUDGED} found  {:.0} ms/search",
        index.len(),
        fast / count,
        shared as f64 / count,
        searching.as_secs_f64() * 1000.0 / count
    );
    if endpoint.is_some() {
        let judged_count = f64::from(asked.saturating_sub(failed).max(1));
        print!(
            "  judged {:.3} (failed {failed})  {:.1} s/judging",
            judged_sum / judged_count,
            judging.as_secs_f64() / judged_count
        );
    }
    println!();
    Ok(())
}
