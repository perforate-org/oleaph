//! What a search reads in a stored value.

use oleaph_data::Format;
use serde_json::Value;

use crate::facts::Facts;

/// The fields of a JSON object that name it, whatever their case.
const TITLES: [&str; 4] = ["title", "name", "headline", "subject"];

/// What a search reads in a value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Contents {
    /// To cut into passages.
    text: String,
    /// What the value is called: words in it tell more than others.
    title: String,
    /// For filters.
    facts: Facts,
}

impl Contents {
    pub(crate) fn text(&self) -> &str {
        &self.text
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
pub(crate) fn contents_of(value: &[u8]) -> Option<Contents> {
    let (_, value) = Format::split(value).ok()?;
    let Ok(json) = serde_json::from_slice::<Value>(value) else {
        let text = std::str::from_utf8(value).ok()?.to_owned();
        let (title, facts) = (String::new(), Facts::default());
        return (!text.trim().is_empty()).then_some(Contents { text, title, facts });
    };
    // An object is found by its facts, and among all, without any text.
    let is_object = json.is_object();
    let (title, facts) = (title_of(&json), Facts::of(&json));
    let text = strings(json).join("\n\n");
    let is_any = is_object || !text.trim().is_empty();
    is_any.then_some(Contents { text, title, facts })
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
