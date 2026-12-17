//! The judge an OleaphDB node may run beside it.
//!
//! A search ranks passages by words and meaning, which is fast but reads
//! no passage. The judge reads them: a decision model (Clef-Flash class)
//! behind llama.cpp's `/v1/systemone` reads a question's best
//! [`CANDIDATES`] passages together, judges for each how likely it
//! answers the question, and then chooses among the best [`FINAL`] which
//! one answers it best. This is glev's `judge-flat` (`DecisionRAG` read flat,
//! without its tree), which took MIRACL-ja's nDCG@10 on 200 questions
//! from 0.519 for the fused top 50 to 0.725 (`experiments/decision_rag`
//! in glev, E1). The prompts and their order here are glev's, word for
//! word: given the same passages and model (Clef-Flash), this crate
//! scored the same 0.725 (`examples/parity.rs`).

mod endpoint;
mod served;

pub use endpoint::{Endpoint, Misjudged};
pub use served::{Judge, Launch, Readiness};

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

/// A passage as the judge ranked it: which of those it was given, and its
/// score, higher better, as a fixed-point number whose 1 is 2^24.
///
/// A passage the final choice ordered scores 1 plus how likely it is the
/// best; another the judge read scores how likely it answers; one it did
/// not read scores 0. So scores order passages as the judge did, and the
/// passages of several searches judged apart merge by how likely each
/// answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Judged {
    /// Which of the passages it is, from 0.
    pub place: usize,
    /// Its score.
    pub score: u32,
}

/// The order the judge at `endpoint` puts `passages` in for `question`,
/// best first, with [`Judged`] scores.
///
/// `passages` are as a search ranked them, best first: the judge orders
/// the first [`CANDIDATES`] by how likely each answers
/// it, the best [`FINAL`] of those by the final choice, and the rest as
/// they came.
///
/// # Errors
///
/// As [`Misjudged`] says.
pub async fn judged(
    endpoint: &Endpoint,
    question: &str,
    passages: &[Passage<'_>],
) -> Result<Vec<Judged>, Misjudged> {
    let read = passages.len().min(CANDIDATES);
    let mut scored = Vec::with_capacity(read);
    let candidates = passages.get(..read).unwrap_or_default();
    for (start, group) in (0..)
        .step_by(PER_REQUEST)
        .zip(candidates.chunks(PER_REQUEST))
    {
        let asked: Vec<String> = (1..=group.len()).map(asked_of).collect();
        let probabilities = endpoint.noul(&state(question, group), &asked).await?;
        scored.extend((start..).zip(probabilities));
    }
    let mut order = ranked(scored, 0.0);
    let head = order.len().min(FINAL);
    if head > 1 {
        let rest = order.split_off(head);
        let best: Vec<Passage<'_>> = order
            .iter()
            .filter_map(|judged| passages.get(judged.place).copied())
            .collect();
        let chosen = endpoint.choice(&state(question, &best), BEST, head).await?;
        let places = order.into_iter().map(|judged| judged.place);
        order = ranked(places.zip(chosen).collect(), 1.0);
        order.extend(rest);
    }
    order.extend((read..passages.len()).map(|place| Judged { place, score: 0 }));
    Ok(order)
}

/// `scored` passages, best first, each scoring `above` plus its
/// probability; those scored alike in the order they came.
fn ranked(mut scored: Vec<(usize, f64)>, above: f64) -> Vec<Judged> {
    scored.sort_by(|left, right| right.1.total_cmp(&left.1));
    scored
        .into_iter()
        .map(|(place, probability)| Judged {
            place,
            score: fixed(above, probability),
        })
        .collect()
}

/// What a score of 1 is worth in a [`Judged`] score.
const UNIT: f64 = 16_777_216.0;

/// `above` plus `probability`, as a [`Judged`] score.
#[expect(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a probability is in [0, 1] and `above` is 0 or 1, so the product is in [0, 2^25] and fits a u32"
)]
fn fixed(above: f64, probability: f64) -> u32 {
    ((above + probability.clamp(0.0, 1.0)) * UNIT) as u32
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
