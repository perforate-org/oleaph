//! The fields of a document as a search shows them: with its words marked.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use oleaph_index::{Marked, Piece, Words};
use serde::Serialize;
use serde_json::Value;

use crate::document::Document;

/// What stands for every field that holds a text.
const EVERY: &str = "*";

/// What a search's answer shows of each document beside itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct Showing {
    /// The fields to show whole.
    whole: Vec<String>,
    /// The fields to show excerpts of.
    excerpts: Vec<String>,
    /// How many characters an excerpt has, at most.
    length: u32,
}

/// The fields of a document as a search's answer shows them.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Shown<'a> {
    #[serde(rename = "highlight", skip_serializing_if = "BTreeMap::is_empty")]
    whole: BTreeMap<Cow<'a, str>, Html>,
    #[serde(rename = "snippet", skip_serializing_if = "BTreeMap::is_empty")]
    excerpts: BTreeMap<Cow<'a, str>, Html>,
}

/// The texts of a field as HTML, each word looked for in a `<mark>`.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum Html {
    /// Of a field with one value.
    One(String),
    /// Of a field with an array of them.
    Each(Vec<String>),
}

impl Showing {
    /// The fields `whole`, and excerpts of the fields `excerpts` of `length`
    /// characters at most; `None` of no field.
    pub(crate) fn new(whole: Vec<String>, (excerpts, length): (Vec<String>, u32)) -> Option<Self> {
        let has_any = !whole.is_empty() || !excerpts.is_empty();
        has_any.then_some(Self {
            whole,
            excerpts,
            length,
        })
    }

    /// The fields of `document` with `words` marked. One that it does not
    /// have, or that holds no text or number, is absent.
    pub(crate) fn of(&self, document: &Document, words: &Words) -> Shown<'_> {
        // It was read as JSON before.
        let json = serde_json::from_str(document.as_json()).unwrap_or(Value::Null);
        Shown {
            whole: fields_of(&json, &self.whole, &|text| words.mark(text)),
            excerpts: fields_of(&json, &self.excerpts, &|text| {
                words.excerpt(text, self.length)
            }),
        }
    }
}

/// Those of the fields `paths` that `json` has, marked by `mark`.
fn fields_of<'a>(
    json: &Value,
    paths: &'a [String],
    mark: &dyn Fn(&str) -> Marked,
) -> BTreeMap<Cow<'a, str>, Html> {
    let every = if paths.iter().any(|path| path == EVERY) {
        texts_of(json)
    } else {
        BTreeSet::new()
    };
    let named = paths.iter().map(|path| Cow::Borrowed(path.as_str()));
    named
        .chain(every.into_iter().map(Cow::Owned))
        .filter_map(|path| {
            let html = html_of(json, &path, mark)?;
            Some((path, html))
        })
        .collect()
}

/// The paths of the fields of `json` that hold a text.
fn texts_of(json: &Value) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let mut stack = vec![(json, String::new())];
    while let Some((value, path)) = stack.pop() {
        match value {
            Value::String(_) => {
                let _new = paths.insert(path);
            }
            Value::Array(entries) => {
                stack.extend(entries.iter().map(|entry| (entry, path.clone())));
            }
            Value::Object(fields) => stack.extend(fields.iter().map(|(name, inner)| {
                let outer = (!path.is_empty()).then(|| format!("{path}.{name}"));
                (inner, outer.unwrap_or_else(|| name.clone()))
            })),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    paths
}

/// The texts of the field `path` of `json`, marked by `mark`: a field inside
/// another is named by its path, `size.width`, as filters name it, and each
/// entry of an array is a value of the array's field.
fn html_of(json: &Value, path: &str, mark: &dyn Fn(&str) -> Marked) -> Option<Html> {
    let mut texts = Vec::new();
    let mut is_array = false;
    // Each value, with what is left of the path to it.
    let mut stack = vec![(json, Some(path))];
    while let Some(next) = stack.pop() {
        match next {
            (Value::Array(entries), left) => {
                is_array = true;
                stack.extend(entries.iter().rev().map(|entry| (entry, left)));
            }
            (Value::Object(fields), Some(left)) => {
                let fields = fields.iter().rev();
                stack.extend(fields.filter_map(|(name, value)| {
                    let after = left.strip_prefix(name.as_str())?;
                    let inside = || Some((value, Some(after.strip_prefix('.')?)));
                    let it = after.is_empty().then_some((value, None));
                    it.or_else(inside)
                }));
            }
            (Value::String(text), None) => texts.push(html(&mark(text))),
            (Value::Number(number), None) => texts.push(html(&mark(&number.to_string()))),
            _ => {}
        }
    }
    if is_array {
        return (!texts.is_empty()).then_some(Html::Each(texts));
    }
    texts.pop().map(Html::One)
}

/// `marked` as HTML.
fn html(marked: &Marked) -> String {
    let mut html = String::with_capacity(marked.text().len());
    for piece in marked.pieces() {
        match piece {
            Piece::Plain(text) => escape(text, &mut html),
            Piece::Match(text) => {
                html.push_str("<mark>");
                escape(text, &mut html);
                html.push_str("</mark>");
            }
        }
    }
    html
}

/// Appends `text` to `html`, as text wherever in HTML it is put.
fn escape(text: &str, html: &mut String) {
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            c => html.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_index::Words;
    use serde_json::json;

    use super::{Html, html_of, texts_of};

    fn shown(path: &str) -> Option<Html> {
        let document = json!({
            "name": "<b>\"R&D\"'s</b>", "price": 12, "on": true, "none": null, "empty": [],
            "size": {"width": 1.5, "unit": "cm"}, "a.b": "whole", "a": {"c": "inner"},
            "tags": ["x", 3, ["y"], {"k": "z"}],
        });
        html_of(&document, path, &|text| Words::default().mark(text))
    }

    #[test]
    fn a_field_is_shown_by_its_path() {
        let one = |text: &str| Some(Html::One(text.to_owned()));
        let each = |texts: &[&str]| {
            let texts = texts.iter().map(|&text| text.to_owned());
            Some(Html::Each(texts.collect()))
        };
        assert_eq!(shown("price"), one("12"));
        assert_eq!(shown("size.width"), one("1.5"));
        assert_eq!(shown("a.b"), one("whole"));
        assert_eq!(shown("a.c"), one("inner"));
        assert_eq!(shown("tags"), each(&["x", "3", "y"]));
        assert_eq!(shown("tags.k"), each(&["z"]));
        for none in [
            "size", "on", "none", "empty", "other", "pric", "price.", "", "size.",
        ] {
            assert_eq!(shown(none), None, "{none}");
        }
    }

    #[test]
    fn every_field_with_a_text_is_found() {
        let document = json!({
            "name": "a", "price": 12, "on": true, "none": null,
            "size": {"width": 1.5, "unit": {"of": "cm"}},
            "tags": [3, {"k": "z", "n": 1}, "x", ["y"]],
        });
        let paths = ["name", "size.unit.of", "tags", "tags.k"];
        assert_eq!(texts_of(&document), paths.map(str::to_owned).into());
    }

    #[test]
    fn a_text_is_no_markup() {
        let escaped = "&lt;b&gt;&quot;R&amp;D&quot;&#39;s&lt;/b&gt;";
        assert_eq!(shown("name"), Some(Html::One(escaped.to_owned())));
    }
}
