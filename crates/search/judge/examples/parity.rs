//! Measures the judge against a decision model served by llama.cpp, on
//! questions whose relevant passages are known: nDCG@10 of the order the
//! passages came in, and of the order the judge puts them in. Given
//! glev's fused top 50 for MIRACL or MLDR, the judged figure is to match
//! glev's `judge-flat` (0.725 on MIRACL-ja's 200 questions in E1).
//!
//! ```text
//! cargo run --release -p oleaph-judge --example parity -- <host:port> <model> <questions.jsonl> \
//!     [--scores <judged.jsonl>]
//! ```
//!
//! It also prints nDCG@10 of the order a node answers with, the judge's
//! scores [`blended`] with the search's places, which keeps what the
//! search knew where the judge is unsure. With `--scores` it writes, for each question, the place and
//! score the judge gave each passage, best first, to fuse otherwise
//! later without asking the judge again.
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

use std::io::{BufRead as _, Write as _};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use measuring::{CUT, ndcg, read_asked};
use oleaph_judge::{Endpoint, Passage, blended, judged};

#[path = "shared/measuring.rs"]
mod measuring;

/// How long one question may take.
const PATIENCE: Duration = Duration::from_secs(300);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(addr), Some(model), Some(file)) = (args.next(), args.next(), args.next()) else {
        return Err(
            "usage: parity <host:port> <model> <questions.jsonl> [--scores <judged.jsonl>]".into(),
        );
    };
    let mut scores = match (args.next().as_deref(), args.next()) {
        (Some("--scores"), Some(path)) => {
            Some(std::io::BufWriter::new(std::fs::File::create(path)?))
        }
        (None, None) => None,
        _ => return Err("the only option is --scores <judged.jsonl>".into()),
    };
    let mut blended_sum = 0.0;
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
        if let Some(out) = &mut scores {
            let placed: Vec<serde_json::Value> = order
                .iter()
                .map(|judged| serde_json::json!([judged.place, judged.score]))
                .collect();
            let record = serde_json::json!({"question": question.text, "judged": placed});
            writeln!(out, "{record}")?;
        }
        asked = asked.saturating_add(1);
        searched += ndcg(&ids, &question.grades);
        judged_sum += ndcg(&ranked, &question.grades);
        let mixed: Vec<&str> = blended(&order, ids.len())
            .iter()
            .filter_map(|judged| ids.get(judged.place).copied())
            .collect();
        blended_sum += ndcg(&mixed, &question.grades);
    }
    if let Some(out) = &mut scores {
        out.flush()?;
    }
    let count = f64::from(asked.max(1));
    println!(
        "questions {asked} (failed {failed})  nDCG@{CUT} searched {:.3}  judged {:.3}  blended {:.3}  {:.1} s/question",
        searched / count,
        judged_sum / count,
        blended_sum / count,
        took.as_secs_f64() / count
    );
    Ok(())
}
