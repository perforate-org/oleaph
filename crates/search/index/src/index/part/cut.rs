//! Documents cut into passages, to be written as a part.

use std::collections::{BTreeMap, BTreeSet};

use blake3::Hash;

use super::image::Record;
use crate::facts::Facts;
use crate::index::dense::{Dense, Encoder};
use crate::index::error::IndexError;

/// A passage: its document's key and its number there, what is kept of it,
/// and its embedding once made.
pub(in crate::index) type Kept = ((Vec<u8>, u16), Record, Option<Vec<u8>>);

/// Documents cut into passages, some of them embedded.
#[derive(Debug, Default)]
pub(in crate::index) struct Cut {
    passages: Vec<Kept>,
}

impl Cut {
    /// Adds the document at `key`, whose value hashes to `value` and states
    /// `facts`, which is called `title`, and whose passages have `texts`,
    /// none of them embedded. Those after the first `u16::MAX`, some 20
    /// million characters on, are left out: one document must not keep a
    /// shard's others from the index.
    pub(in crate::index) fn add(
        &mut self,
        key: &[u8],
        (value, facts): &(Hash, Facts),
        (title, texts): (String, Vec<String>),
    ) {
        let count = u16::try_from(texts.len()).unwrap_or(u16::MAX);
        // The first passage has it for all.
        let titles = std::iter::once(title).chain(std::iter::repeat(String::new()));
        let passages = (0..count).zip(titles.zip(texts));
        self.passages.extend(passages.map(|(number, own)| {
            let record = Record::new(own, (*value, facts.clone()));
            ((key.to_vec(), number), record, None)
        }));
    }

    /// Adds the document at `key`, as [`Self::add`] does, that has the vector
    /// `row` and no text.
    pub(in crate::index) fn place(&mut self, key: &[u8], value: &(Hash, Facts), row: &[u8]) {
        let first = self.passages.len();
        self.add(key, value, (String::new(), vec![String::new()]));
        for (_, _, vector) in self.passages.iter_mut().skip(first) {
            *vector = Some(row.to_vec());
        }
    }

    /// The texts of the passages that are not embedded, each once.
    fn unembedded(&self) -> Vec<&str> {
        let texts: BTreeSet<&str> = self
            .passages
            .iter()
            .filter(|(_, _, row)| row.is_none())
            .map(|(_, record, _)| record.text())
            .collect();
        texts.into_iter().collect()
    }

    /// Embeds each passage that is not embedded with `encoder`.
    pub(in crate::index) fn encode(&mut self, encoder: &Encoder) -> Result<(), IndexError> {
        let texts = self.unembedded();
        let made = encoder.encode(&texts)?;
        let made = texts.into_iter().map(str::to_owned).zip(made);
        self.embed(
            &made
                .filter_map(|(text, dense)| Some((text, dense?)))
                .collect(),
        );
        Ok(())
    }

    /// Gives each passage that is not embedded the embedding of its text in
    /// `embeddings`, if there is one.
    pub(in crate::index) fn embed(&mut self, embeddings: &BTreeMap<String, Dense>) {
        for (_, record, row) in &mut self.passages {
            let made = embeddings.get(record.text()).filter(|_| row.is_none());
            if let Some((made, late)) = made.cloned().map(Dense::into_parts) {
                record.answer_by(late);
                *row = Some(made);
            }
        }
    }

    /// The embedding of each passage that has one, by its text.
    pub(in crate::index) fn embeddings(self) -> BTreeMap<String, Dense> {
        self.passages
            .into_iter()
            .filter_map(|(_, record, row)| {
                let late = record.late().cloned();
                Some((record.text().to_owned(), Dense::new(row?, late)))
            })
            .collect()
    }

    /// The passages in the order of their documents' keys and their numbers.
    pub(super) fn into_passages(mut self) -> Vec<Kept> {
        self.passages.sort_by(|a, b| a.0.cmp(&b.0));
        self.passages
    }
}

impl FromIterator<Kept> for Cut {
    fn from_iter<I: IntoIterator<Item = Kept>>(iter: I) -> Self {
        Self {
            passages: iter.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use blake3::Hash;
    use oleaph_infer::LateVectors;

    use super::{Cut, Dense, Facts};

    #[test]
    fn a_text_is_embedded_once_and_keeps_its_embedding() {
        let mut cut = Cut::default();
        let value = (Hash::from_bytes([1; 32]), Facts::default());
        let texts = |texts: &[&str]| {
            let texts = texts.iter().map(|&text| text.to_owned());
            (String::new(), texts.collect())
        };
        cut.add(b"a", &value, texts(&["ship", "nerve"]));
        cut.add(b"b", &value, texts(&["ship"]));
        assert_eq!(cut.unembedded(), ["nerve", "ship"], "each once");
        let made = |text: &str, row: u8| [(text.to_owned(), Dense::new(vec![row], None))].into();
        cut.embed(&made("ship", 1));
        assert_eq!(cut.unembedded(), ["nerve"]);
        cut.embed(&made("ship", 2));
        let late = LateVectors::from_words(vec![7]);
        let nerve = Dense::new(vec![3], Some(late.clone()));
        cut.embed(&[("nerve".to_owned(), nerve)].into());
        let passages = cut.into_passages();
        let kept: Vec<Option<&LateVectors>> = passages
            .iter()
            .map(|(_, record, _)| record.late())
            .collect();
        assert_eq!(kept, [None, Some(&late), None]);
        let rows: Vec<Option<Vec<u8>>> = passages.into_iter().map(|(_, _, row)| row).collect();
        assert_eq!(rows, [Some(vec![1]), Some(vec![3]), Some(vec![1])]);
    }

    #[test]
    fn a_text_too_long_to_number_is_kept_up_to_where_it_can_be() {
        let mut cut = Cut::default();
        let value = (Hash::from_bytes([1; 32]), Facts::default());
        let passages = usize::from(u16::MAX) + 2;
        cut.add(b"a", &value, (String::new(), vec![String::new(); passages]));
        let kept = cut.into_passages();
        assert_eq!(kept.len(), usize::from(u16::MAX));
        let last = kept.last().map(|(place, ..)| place.clone());
        assert_eq!(last, Some((b"a".to_vec(), u16::MAX - 1)));
    }
}
