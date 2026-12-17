//! Measures the judge against a decision model served by llama.cpp, on
//! questions whose relevant passages are known: nDCG@10 of the order the
//! passages came in, and of the order the judge puts them in. Given
//! glev's fused top 50 for MIRACL or MLDR, the judged figure is to match
//! glev's `judge-flat` (0.725 on MIRACL-ja's 200 questions in E1).
//!
//! ```text
//! cargo run --release -p oleaph-judge --example parity -- <host:port> <model> <questions.jsonl>
//! ```
//!
//! Each line of the file is one question:
//! `{"question": "..", "passages": [{"id": "..", "title": ".." | null, "text": ".."}, ..],
//! "grades": {"<id>": <grade>, ..}}`, the passages best first as the
//! search ranked them, and each relevant passage's grade (above 0).
#![expect(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a measuring tool: nDCG is a ratio of sums of fractions, and it prints what it measured"
)]

use std::collections::BTreeMap;
use std::io::BufRead as _;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use oleaph_judge::{Endpoint, Passage, judged};
use serde_json::Value;

/// How long one question may take.
const PATIENCE: Duration = Duration::from_secs(300);

/// How many of an order nDCG counts.
const CUT: usize = 10;

/// One question as the file gives it.
struct Asked {
    text: String,
    passages: Vec<(String, Option<String>, String)>,
    grades: BTreeMap<String, f64>,
}

fn read_asked(line: &str) -> Option<Asked> {
    let value: Value = serde_json::from_str(line).ok()?;
    let passages = value
        .get("passages")?
        .as_array()?
        .iter()
        .map(|passage| {
            Some((
                passage.get("id")?.as_str()?.to_owned(),
                passage
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                passage.get("text")?.as_str()?.to_owned(),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let grades = value
        .get("grades")?
        .as_object()?
        .iter()
        .map(|(id, grade)| Some((id.clone(), grade.as_f64()?)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    Some(Asked {
        text: value.get("question")?.as_str()?.to_owned(),
        passages,
        grades,
    })
}

/// nDCG@[`CUT`] of `order`, ids best first, against `grades`.
fn ndcg(order: &[&str], grades: &BTreeMap<String, f64>) -> f64 {
    let gain = |rank: usize, grade: f64| (grade.exp2() - 1.0) / (rank as f64 + 2.0).log2();
    let dcg: f64 = order
        .iter()
        .take(CUT)
        .enumerate()
        .map(|(rank, id)| gain(rank, grades.get(*id).copied().unwrap_or(0.0)))
        .sum();
    let mut ideal: Vec<f64> = grades.values().copied().collect();
    ideal.sort_by(|left, right| right.total_cmp(left));
    let best: f64 = ideal
        .iter()
        .take(CUT)
        .enumerate()
        .map(|(rank, grade)| gain(rank, *grade))
        .sum();
    if best > 0.0 { dcg / best } else { 0.0 }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(addr), Some(model), Some(file)) = (args.next(), args.next(), args.next()) else {
        return Err("usage: parity <host:port> <model> <questions.jsonl>".into());
    };
    let endpoint = Endpoint::new(addr.parse::<SocketAddr>()?, model, PATIENCE);
    let reader = std::io::BufReader::new(std::fs::File::open(file)?);
    let (mut asked, mut searched, mut judged_sum, mut took) = (0_u32, 0.0, 0.0, Duration::ZERO);
    let mut failed = 0_u32;
    for line in reader.lines() {
        let Some(question) = read_asked(&line?) else {
            return Err("a line is not a question".into());
        };
        let passages: Vec<Passage<'_>> = question
            .passages
            .iter()
            .map(|(_, title, text)| Passage::new(title.as_deref(), text))
            .collect();
        let ids: Vec<&str> = question
            .passages
            .iter()
            .map(|(id, ..)| id.as_str())
            .collect();
        let started = Instant::now();
        let Ok(order) = judged(&endpoint, &question.text, &passages).await else {
            failed = failed.saturating_add(1);
            eprintln!("misjudged: {}", question.text);
            continue;
        };
        took = took.saturating_add(started.elapsed());
        let ranked: Vec<&str> = order
            .iter()
            .filter_map(|judged| ids.get(judged.place).copied())
            .collect();
        asked = asked.saturating_add(1);
        searched += ndcg(&ids, &question.grades);
        judged_sum += ndcg(&ranked, &question.grades);
    }
    let count = f64::from(asked.max(1));
    println!(
        "questions {asked} (failed {failed})  nDCG@{CUT} searched {:.3}  judged {:.3}  {:.1} s/question",
        searched / count,
        judged_sum / count,
        took.as_secs_f64() / count
    );
    Ok(())
}
