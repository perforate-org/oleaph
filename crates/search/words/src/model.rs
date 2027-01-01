//! The model that embeds the texts, and what it lately made of questions.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

use oleaph_client::ModelDigest;
use oleaph_data::Reading;
use oleaph_index::{Counting, Encoder, Glimpse, IndexError, Probe};
use parking_lot::Mutex;

/// How many questions are kept with what was made of them: each shard that this
/// node leads is asked the same one.
const KEPT: usize = 64;

/// What is made of a question, once it is: `None` where the model fails on it.
type Made = Arc<OnceLock<Option<Arc<Probe>>>>;

/// How a node makes vectors of texts, if it does.
#[derive(Debug)]
pub(crate) struct Model {
    encoder: Encoder,
    /// The newest first.
    asked: Mutex<VecDeque<(Arc<str>, Made)>>,
}

impl Model {
    /// That of `encoder`.
    pub(crate) fn new(encoder: Encoder) -> Self {
        Self {
            encoder,
            asked: Mutex::default(),
        }
    }

    /// What tells it from others; `None` where there is none.
    pub(crate) fn digest(&self) -> Option<ModelDigest> {
        self.encoder.model()
    }

    /// How an index is made that has such a `reading`; `None` where that takes a
    /// model and there is none.
    pub(crate) fn encoder(&self, reading: Reading) -> Option<Encoder> {
        match reading {
            Reading::Words => Some(Encoder::Lexical),
            Reading::Meaning => self.digest().map(|_| self.encoder.clone()),
            Reading::Vector(shape) => Some(Encoder::Given(shape.length())),
        }
    }

    /// Whether it tells how well texts answer a question, word by word of it.
    pub(crate) fn tells_answers(&self) -> bool {
        self.encoder.reranks()
    }

    /// What answers the question that it made `probe` of, in what is `seen` of an
    /// index that it embeds for, of those of the `documents` that are `counted`.
    pub(crate) fn answers(
        &self,
        probe: &Probe,
        seen: &Glimpse,
        documents: &BTreeSet<&[u8]>,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        seen.late((&self.encoder, probe), documents, counted)
    }

    /// What it makes of `text`; `None` where that is nothing.
    pub(crate) fn embed(&self, text: &Arc<str>) -> Option<Arc<Probe>> {
        // Whoever asks the same meanwhile waits for it, and nobody else does.
        let made = self.made(text);
        let embed = || Some(self.encoder.query(text).ok()??.into());
        made.get_or_init(embed).clone()
    }

    /// Where what is made of `text` is kept.
    fn made(&self, text: &Arc<str>) -> Made {
        let mut asked = self.asked.lock();
        let at = asked.iter().position(|(other, _)| other == text);
        let (text, made) = at
            .and_then(|at| asked.remove(at))
            .unwrap_or_else(|| (Arc::clone(text), Made::default()));
        asked.push_front((text, Arc::clone(&made)));
        asked.truncate(KEPT);
        drop(asked);
        made
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_data::{Likeness, Reading, Shape};
    use oleaph_index::Encoder;

    use super::{KEPT, Model};

    #[test]
    fn the_latest_questions_are_kept() {
        let model = Model::new(Encoder::Lexical);
        let text = |number: usize| Arc::from(number.to_string());
        let first = model.made(&text(0));
        for number in 1..KEPT {
            let _made = model.made(&text(number));
        }
        assert!(Arc::ptr_eq(&first, &model.made(&text(0))), "asked again");
        let second = model.made(&text(1));
        let _newest = model.made(&text(KEPT));
        assert!(Arc::ptr_eq(&first, &model.made(&text(0))), "it is newer");
        assert!(Arc::ptr_eq(&second, &model.made(&text(1))));
        assert_eq!(model.asked.lock().len(), KEPT);
        for number in KEPT..KEPT * 2 {
            let _made = model.made(&text(number));
        }
        assert!(!Arc::ptr_eq(&first, &model.made(&text(0))), "long ago");
    }

    #[test]
    fn without_a_model_no_text_has_a_meaning() {
        let model = Model::new(Encoder::Lexical);
        assert_eq!(model.digest(), None);
        assert!(model.embed(&"tea".into()).is_none());
        assert!(!model.tells_answers());
        assert!(model.encoder(Reading::Meaning).is_none());
        let shape = Shape::new(3, Likeness::Dot).unwrap();
        let given = model.encoder(Reading::Vector(shape));
        assert!(matches!(given, Some(Encoder::Given(3))));
        let words = model.encoder(Reading::Words);
        assert!(matches!(words, Some(Encoder::Lexical)));
    }
}
