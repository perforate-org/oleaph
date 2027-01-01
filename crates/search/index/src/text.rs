//! What a search reads in a stored value.

use blake3::{Hash, Hasher};
use leaph_gql::Value as Stated;
use oleaph_data::unmarked;
use serde_json::Value;

use crate::facts::Facts;

/// The fields of a JSON object that name it, whatever their case.
const TITLES: [&str; 4] = ["title", "name", "headline", "subject"];

/// A document to index.
#[derive(Debug, Clone, PartialEq)]
pub struct Document(Kind);

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// A stored value, which is read for what it is.
    Stored(Vec<u8>),
    /// A text, and what is stated of it under names.
    Told(String, Vec<(String, Stated)>),
    /// A vector, as little-endian `f32`s, and the same.
    Placed(Vec<u8>, Vec<(String, Stated)>),
}

impl From<Vec<u8>> for Document {
    fn from(value: Vec<u8>) -> Self {
        Self(Kind::Stored(value))
    }
}

impl Document {
    /// One whose words are those of `text` alone, whatever it looks like, and of
    /// which `stated` are the facts that a [`Filter`](crate::Filter) goes by, each
    /// a value under a name: one of a kind that has no order is left out. Without a
    /// word it is no document.
    #[must_use]
    pub const fn told(text: String, stated: Vec<(String, Stated)>) -> Self {
        Self(Kind::Told(text, stated))
    }

    /// One without a word, which is found by how near `vector` is to another
    /// ([`Glimpse::near`](crate::Glimpse::near)), in an index whose documents
    /// [come with theirs](crate::Encoder::Given). `stated` is as of
    /// [`Self::told`].
    #[must_use]
    pub fn placed(vector: &[f32], stated: Vec<(String, Stated)>) -> Self {
        let row = vector.iter().flat_map(|value| value.to_le_bytes());
        Self(Kind::Placed(row.collect(), stated))
    }

    /// What tells it from any other.
    pub(crate) fn hash(&self) -> Hash {
        match &self.0 {
            Kind::Stored(value) => blake3::hash(value),
            Kind::Told(text, stated) => {
                hash_with("oleaph 2026-12 told document", stated, text.as_bytes())
            }
            Kind::Placed(row, stated) => hash_with("oleaph 2027-01 placed document", stated, row),
        }
    }

    /// What a search reads in it, if anything.
    pub(crate) fn contents(&self) -> Option<Contents> {
        match &self.0 {
            Kind::Stored(value) => contents_of(value),
            Kind::Told(text, _) if text.trim().is_empty() => None,
            Kind::Told(text, stated) => Some(Contents {
                text: text.clone(),
                title: String::new(),
                facts: Facts::stated(stated.iter()),
                row: None,
            }),
            Kind::Placed(row, stated) => Some(Contents {
                text: String::new(),
                title: String::new(),
                facts: Facts::stated(stated.iter()),
                row: Some(row.clone()),
            }),
        }
    }
}

/// The hash of `contents` and of what is `stated` of them, for `purpose`.
fn hash_with(purpose: &str, stated: &[(String, Stated)], contents: &[u8]) -> Hash {
    let facts = Facts::stated(stated.iter());
    let mut hasher = Hasher::new_derive_key(purpose);
    let _hashed = hasher.update(blake3::hash(facts.as_bytes()).as_bytes());
    hasher.update(contents).finalize()
}

/// What a search reads in a value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Contents {
    /// To cut into passages.
    text: String,
    /// What the value is called: words in it tell more than others.
    title: String,
    /// For filters.
    facts: Facts,
    /// The vector that it came with, as little-endian `f32`s.
    row: Option<Vec<u8>>,
}

impl Contents {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The vector that it came with.
    pub(crate) fn row(&self) -> Option<&[u8]> {
        self.row.as_deref()
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    pub(crate) fn into_facts(self) -> Facts {
        self.facts
    }
}

/// What a search reads in `value`, if it is a JSON object or has any text.
/// The title is the
/// strings in the fields of a JSON object that [name](TITLES) it, which its
/// text has too. The text is the strings of a JSON object or array,
/// one paragraph each (an object's in the order of their keys), a JSON string,
/// or the value itself when it is UTF-8 and not JSON. Other JSON (numbers,
/// booleans, null) and bytes that are not UTF-8 hold no text. A value that says
/// its [`Format`], as an app may keep it, is read without that.
fn contents_of(value: &[u8]) -> Option<Contents> {
    let (_, value) = unmarked(value).ok()?;
    let Ok(json) = serde_json::from_slice::<Value>(value) else {
        let text = std::str::from_utf8(value).ok()?.to_owned();
        let (title, facts) = (String::new(), Facts::default());
        return (!text.trim().is_empty()).then_some(Contents {
            text,
            title,
            facts,
            row: None,
        });
    };
    // An object is found by its facts, and among all, without any text.
    let is_object = json.is_object();
    let (title, facts) = (title_of(&json), Facts::of(&json));
    let text = strings(json).join("\n\n");
    let is_any = is_object || !text.trim().is_empty();
    is_any.then_some(Contents {
        text,
        title,
        facts,
        row: None,
    })
}

/// The strings in the fields that name `json`.
fn title_of(json: &Value) -> String {
    let fields = json.as_object().into_iter().flatten();
    let named = fields.filter(|(field, _)| TITLES.iter().any(|t| field.eq_ignore_ascii_case(t)));
    named
        .flat_map(|(_, value)| strings(value.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The strings in `json`: an array's in order, an object's by key.
fn strings(json: Value) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![json];
    while let Some(value) = stack.pop() {
        match value {
            Value::String(text) => found.push(text),
            Value::Array(items) => stack.extend(items.into_iter().rev()),
            Value::Object(fields) => stack.extend(fields.into_iter().rev().map(|(_, field)| field)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::contents_of;

    fn text_of(value: &[u8]) -> Option<String> {
        contents_of(value).map(|contents| contents.text)
    }

    #[test]
    fn plain_text_is_its_own_text() {
        assert_eq!(
            text_of("今日は晴れ".as_bytes()).as_deref(),
            Some("今日は晴れ")
        );
    }

    #[test]
    fn a_value_that_says_its_format_is_read_without_that() {
        assert_eq!(text_of(b"\xC1\x02\"Tea\"").as_deref(), Some("Tea"));
        assert_eq!(text_of(b"\xC1"), None);
    }

    #[test]
    fn json_strings_are_paragraphs_by_key() {
        let value = br#"{"title": "Tea", "tags": ["green", 3], "body": {"text": "Steep it."}}"#;
        assert_eq!(text_of(value).as_deref(), Some("Steep it.\n\ngreen\n\nTea"));
    }

    #[test]
    fn the_fields_that_name_a_value_are_its_title() {
        let title = |value: &[u8]| contents_of(value).unwrap().title;
        let value = br#"{"Title": "Tea", "name": {"en": "Sencha", "n": 1}, "body": "Steep"}"#;
        assert_eq!(title(value), "Tea\nSencha");
        assert_eq!(title(br#"{"body": {"title": "Tea"}}"#), "", "only its own");
        assert_eq!(title(br#"["title"]"#), "");
        assert_eq!(title(b"title"), "");
    }

    #[test]
    fn values_without_words_hold_no_text() {
        assert_eq!(text_of(b"42"), None);
        assert_eq!(text_of(b"null"), None);
        assert_eq!(text_of(b"  "), None);
        assert_eq!(text_of(&[0xff, 0xfe]), None);
        assert_eq!(text_of(b"[1]"), None);
        let object = text_of(br#"{"n": 1}"#);
        assert_eq!(object.as_deref(), Some(""), "it has a fact");
    }
}
