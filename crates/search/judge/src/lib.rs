//! The judge an Oleaph DB node may run beside it.
//!
//! A search ranks passages by words and meaning, which is fast but reads
//! no passage. The judge reads them: a decision model (Clef-Flash class)
//! behind llama.cpp's `/v1/systemone` reads a question's best
//! [`CANDIDATES`] passages together, judges for each how likely it
//! answers the question, and then chooses among the best [`FINAL`] which
//! one answers it best. This is glev's `judge-flat` (`DecisionRAG` read flat,
//! without its tree), which took MIRACL-ja's nDCG@10 on 200 questions
//! from 0.519 for the fused top 50 to 0.725 (`experiments/decision_rag`
//! in glev, E1). The judging itself is glev's `glev-judge`, its prompts
//! word for word those of the experiment (given the same passages and
//! model, Oleaph DB's copy of them, before they moved to glev, scored the
//! same 0.725; `examples/parity.rs` measures it). The judge alone tops
//! out near 0.73 there and pulls a stronger search down, so a node
//! answers with its scores [`blended`] with the search's places: 0.765
//! over Oleaph DB's own search (0.623 alone) on the same questions. This
//! crate serves the model and sends glev's requests to it.

mod endpoint;
mod served;

pub use endpoint::{Endpoint, Misjudged};
pub use glev_judge::{
    CANDIDATES, FINAL, Judged, PER_REQUEST, Passage, READ_CHARS, SEARCH_QUARTERS, blended,
};
pub use served::{Judge, Launch, Readiness};

/// The order the judge at `endpoint` puts `passages` in for `question`,
/// best first, with [`Judged`] scores, as glev's [`glev_judge::Flat`]
/// asks it.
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
    let flat = glev_judge::Flat::new(question, passages);
    let mut answers = Vec::new();
    for request in flat.reads().map_err(Misjudged::unasked)? {
        answers.push(endpoint.decide(&request).await?);
    }
    let choosing = flat.read(&answers).map_err(Misjudged::Malformed)?;
    let chosen = match choosing.choice() {
        Some(choice) => Some(endpoint.decide(choice).await?),
        None => None,
    };
    choosing
        .chose(chosen.as_ref())
        .map_err(Misjudged::Malformed)
}

#[cfg(test)]
mod tests;
