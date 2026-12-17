//! The text of a stored value.

use serde_json::Value;

/// The text search reads in `value`: the strings of a JSON object or array,
/// one paragraph each (an object's in the order of their keys), a JSON string, or the value itself when it is UTF-8
/// and not JSON. Other JSON (numbers, booleans, null) and bytes that are not
/// UTF-8 hold no text.
pub(crate) fn text_of(value: &[u8]) -> Option<String> {
    let text = match serde_json::from_slice::<Value>(value) {
        Ok(json) => strings(json).join("\n\n"),
        Err(_) => std::str::from_utf8(value).ok()?.to_owned(),
    };
    (!text.trim().is_empty()).then_some(text)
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
    use super::text_of;

    #[test]
    fn plain_text_is_its_own_text() {
        assert_eq!(
            text_of("今日は晴れ".as_bytes()).as_deref(),
            Some("今日は晴れ")
        );
    }

    #[test]
    fn json_strings_are_paragraphs_by_key() {
        let value = br#"{"title": "Tea", "tags": ["green", 3], "body": {"text": "Steep it."}}"#;
        assert_eq!(text_of(value).as_deref(), Some("Steep it.\n\ngreen\n\nTea"));
    }

    #[test]
    fn values_without_words_hold_no_text() {
        assert_eq!(text_of(b"42"), None);
        assert_eq!(text_of(b"null"), None);
        assert_eq!(text_of(b"  "), None);
        assert_eq!(text_of(&[0xff, 0xfe]), None);
        assert_eq!(text_of(br#"{"n": 1}"#), None);
    }
}
