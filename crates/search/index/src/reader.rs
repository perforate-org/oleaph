//! Reading the best of what a search found, on as many threads as the
//! machine has.

use std::num::NonZero;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use oleaph_infer::{RerankError, Reranker};

/// How many searches read or wait to, at most: as many as are read before
/// whoever asked gives up. Each that waits holds a thread.
const MOST_WAITING: usize = 16;

/// Reads what a search found, to tell how well each answers its question:
/// what [`Index::search_reranked`](crate::Index::search_reranked) ranks by.
///
/// A search takes every core for as long as it reads, so one reads at a
/// time, and those that share a `Reader` wait their turn, 16 at most.
#[derive(Debug)]
pub struct Reader {
    model: Reranker,
    turn: Mutex<()>,
    /// Held by each search that reads or waits to, beside this one.
    waiting: Arc<()>,
}

impl Reader {
    /// Reads with `model`.
    #[must_use]
    pub fn new(model: Reranker) -> Self {
        Self {
            model,
            turn: Mutex::new(()),
            waiting: Arc::default(),
        }
    }

    /// How well each of `texts` answers `question`, in order, as
    /// [`Reranker::score`] says it.
    ///
    /// # Errors
    ///
    /// [`Unread::Busy`] when too many searches wait already, and
    /// [`Unread::Failed`] when the model fails.
    pub(crate) fn read(&self, question: &str, texts: &[String]) -> Result<Vec<f32>, Unread> {
        let waits = Arc::clone(&self.waiting);
        if Arc::strong_count(&self.waiting) > MOST_WAITING.saturating_add(1) {
            return Err(Unread::Busy);
        }
        let threads = thread::available_parallelism().map_or(1, NonZero::get);
        let next = AtomicUsize::new(0);
        // The texts differ in length, so each thread takes the next one left.
        let read = || {
            std::iter::from_fn(|| {
                let place = next.fetch_add(1, Ordering::Relaxed);
                Some((place, texts.get(place)?))
            })
            .map(|(place, text)| Ok((place, self.model.score(question, text)?)))
            .collect::<Result<Vec<_>, Unread>>()
        };
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut scores = thread::scope(|scope| {
            let workers: Vec<_> = (0..threads.min(texts.len()))
                .map(|_| scope.spawn(read))
                .collect();
            let mut all = Vec::with_capacity(texts.len());
            for worker in workers {
                match worker.join() {
                    Ok(scores) => all.extend(scores?),
                    Err(panicked) => std::panic::resume_unwind(panicked),
                }
            }
            Ok::<_, Unread>(all)
        })?;
        drop(turn);
        drop(waits);
        scores.sort_unstable_by_key(|(place, _)| *place);
        Ok(scores.into_iter().map(|(_, score)| score).collect())
    }
}

/// Why a [`Reader`] did not read what a search found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unread {
    /// Too many searches wait for it already.
    #[error("too many searches wait to be reranked: try again")]
    Busy,
    /// The model failed on the question and a text.
    #[error(transparent)]
    Failed(#[from] RerankError),
}

#[cfg(test)]
pub(crate) mod tests {
    use std::error::Error;
    use std::fs;
    use std::sync::Arc;

    use oleaph_infer::{Digest, ModelFile, Reranker};

    use super::{MOST_WAITING, Reader, Unread};

    /// The tiny random cross-encoder `oleaph-infer`'s tests use.
    const RANKER: &[u8] = include_bytes!("../../infer/tests/ranker.glevemb1");

    pub(crate) fn tiny() -> Result<Reader, Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("model.glevemb1");
        fs::write(&path, RANKER)?;
        let model = Reranker::open(&ModelFile::new(path, Digest::of(RANKER)))?;
        Ok(Reader::new(model))
    }

    #[test]
    fn each_text_is_scored_in_its_place() {
        let reader = tiny().unwrap();
        let words = ["ship", "sea", "harbour", "nerve", "brain", "foam", "fire"];
        let texts: Vec<String> = (1..=words.len()).map(|n| words[..n].join(" ")).collect();
        let alone: Vec<f32> = texts
            .iter()
            .map(|text| reader.model.score("which ship", text).unwrap())
            .collect();
        assert_eq!(reader.read("which ship", &texts).unwrap(), alone);
        assert!(reader.read("which ship", &[]).unwrap().is_empty());
    }

    #[test]
    fn a_reader_that_too_many_wait_for_is_busy() {
        let reader = tiny().unwrap();
        let texts = ["ship".to_owned()];
        let mut others: Vec<Arc<()>> = (0..MOST_WAITING)
            .map(|_| Arc::clone(&reader.waiting))
            .collect();
        let busy = reader.read("sea", &texts);
        assert!(matches!(busy, Err(Unread::Busy)), "{busy:?}");
        drop(others.pop());
        assert!(reader.read("sea", &texts).is_ok(), "one left");
        assert!(reader.read("sea", &texts).is_ok(), "and it left too");
    }
}
