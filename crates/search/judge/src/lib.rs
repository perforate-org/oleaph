//! The judge an OleaphDB node may run beside it.
//!
//! A search ranks passages by words and meaning, which is fast but reads
//! no passage. The judge reads them: a decision model (Clef-Flash class)
//! behind llama.cpp's `/v1/systemone` reads a question's best
//! [`CANDIDATES`] passages together, judges for each how likely it
//! answers the question, and then chooses among the best [`FINAL`] which
//! one answers it best. This is glev's `judge-flat` (`DecisionRAG` read flat,
//! without its tree), which took MIRACL-ja's nDCG@10 from 0.594 for the
//! fused ranking to 0.722 (`experiments/decision_rag` in glev); the
//! prompts here are glev's, word for word, so a node scores as glev did.

mod endpoint;

pub use endpoint::{Endpoint, Misjudged};

/// How many of a ranking's best passages the judge reads.
pub const CANDIDATES: usize = 50;

/// How many passages one request judges: the model reads them in one
/// context, which a request of 25 passages of [`READ_CHARS`] keeps within
/// 16k tokens.
pub const PER_REQUEST: usize = 25;

/// How many of the judged passages the final choice orders.
pub const FINAL: usize = 20;

/// How many characters of a passage the judge reads.
pub const READ_CHARS: usize = 160;

/// What the judge is asked of passage `n`.
fn asked_of(n: usize) -> String {
    format!("Does passage [{n}] contain information that answers the user's question?")
}

/// What the final choice asks.
const BEST: &str = "Which passage best answers the user's question?";

/// A passage as the judge reads it: its text, cut to [`READ_CHARS`],
/// after the title of its document, if it has one, in parentheses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Passage<'a> {
    title: Option<&'a str>,
    text: &'a str,
}

impl<'a> Passage<'a> {
    /// The passage `text`, of a document titled `title` if it is.
    #[must_use]
    pub const fn new(title: Option<&'a str>, text: &'a str) -> Self {
        Self { title, text }
    }

    /// What the judge reads of it.
    fn read(self) -> String {
        let cut: String = self.text.chars().take(READ_CHARS).collect();
        match self.title {
            Some(title) => format!("({title}) {cut}"),
            None => cut,
        }
    }
}

/// The order the judge at `endpoint` puts `passages` in for `question`,
/// as [`Endpoint::judged`] says.
async fn flat(
    endpoint: &Endpoint,
    question: &str,
    passages: &[Passage<'_>],
) -> Result<Vec<usize>, Misjudged> {
    let read = passages.len().min(CANDIDATES);
    let mut scored = Vec::with_capacity(read);
    let mut start = 0;
    while start < read {
        let end = read.min(start.saturating_add(PER_REQUEST));
        let group = passages.get(start..end).unwrap_or_default();
        let asked: Vec<String> = (1..=group.len()).map(asked_of).collect();
        let probabilities = endpoint.noul(&state(question, group), &asked).await?;
        scored.extend((start..end).zip(probabilities));
        start = end;
    }
    let mut order = ranked(scored);
    let head = order.len().min(FINAL);
    if head > 1 {
        let rest = order.split_off(head);
        let best: Vec<Passage<'_>> = order
            .iter()
            .filter_map(|&place| passages.get(place).copied())
            .collect();
        let chosen = endpoint.choice(&state(question, &best), BEST, head).await?;
        order = ranked(order.into_iter().zip(chosen).collect());
        order.extend(rest);
    }
    order.extend(read..passages.len());
    Ok(order)
}

/// `scored` passages, best first; those scored alike in the order they
/// came.
fn ranked(mut scored: Vec<(usize, f64)>) -> Vec<usize> {
    scored.sort_by(|left, right| right.1.total_cmp(&left.1));
    scored.into_iter().map(|(place, _)| place).collect()
}

/// What the judge reads: the question, then `passages` numbered from 1,
/// as glev words it.
fn state(question: &str, passages: &[Passage<'_>]) -> String {
    let lines: Vec<String> = passages
        .iter()
        .enumerate()
        .map(|(place, passage)| format!("[{}] {}", place.saturating_add(1), passage.read()))
        .collect();
    format!(
        "User question: {question}\n\nPassages:\n{}",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests;
