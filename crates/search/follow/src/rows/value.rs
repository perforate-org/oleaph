//! Values of a database as JSON.

use serde_json::value::RawValue;

/// How a value, told as text, is written in JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `t` is true, and `f` false.
    Flag,
    /// A number, or a text where JSON has no such number, as `NaN`.
    Number,
    /// It is JSON.
    Json,
    /// A text.
    Text,
    /// Several of a kind, parted by a character.
    List(Box<Self>, char),
    /// It is nothing to search for or to show, and left out: bytes, and what
    /// was made of others for an index.
    Hidden,
}

impl Kind {
    /// The kind of the type called `name`.
    pub(crate) fn of(name: &str) -> Self {
        match name {
            "bool" => Self::Flag,
            "int2" | "int4" | "int8" | "oid" | "float4" | "float8" | "numeric" => Self::Number,
            "json" | "jsonb" => Self::Json,
            "bytea" | "tsvector" | "vector" | "halfvec" | "sparsevec" => Self::Hidden,
            _ => Self::Text,
        }
    }

    /// The kind of arrays of this one, whose texts part them by
    /// `delimiter`.
    pub(crate) fn listed(self, delimiter: char) -> Self {
        if self == Self::Hidden {
            return self;
        }
        Self::List(Box::new(self), delimiter)
    }

    /// `text`, a value of this kind.
    pub(crate) fn json(&self, text: &str) -> Box<RawValue> {
        let raw = |json: &str| RawValue::from_string(json.to_owned()).ok();
        let json = match self {
            Self::Flag => raw(if text == "t" { "true" } else { "false" }),
            Self::Number | Self::Json => raw(text),
            Self::List(of, delimiter) => list(of, *delimiter, text).and_then(|json| raw(&json)),
            Self::Text | Self::Hidden => None,
        };
        let as_text = || serde_json::value::to_raw_value(text).ok();
        json.or_else(as_text)
            .unwrap_or_else(|| RawValue::NULL.to_owned())
    }
}

/// The array `text` of values of the kind `of`, as JSON.
fn list(of: &Kind, delimiter: char, text: &str) -> Option<String> {
    // Before one that does not count from 1, how it counts: `[0:1]={…}`.
    let text = match text.strip_prefix('[') {
        Some(rest) => rest.split_once('=')?.1,
        None => text,
    };
    let mut letters = text.chars();
    let mut json = String::with_capacity(text.len());
    // What was read of an element: its letters, and whether it was quoted.
    let mut element: Option<(String, Quoted)> = None;
    while let Some(letter) = letters.next() {
        match letter {
            '{' => json.push('['),
            '}' => {
                finish(&mut json, of, element.take());
                json.push(']');
            }
            '"' => {
                let mut quoted = String::new();
                loop {
                    match letters.next()? {
                        '"' => break,
                        '\\' => quoted.push(letters.next()?),
                        other => quoted.push(other),
                    }
                }
                element = Some((quoted, Quoted::Yes));
            }
            parting if parting == delimiter => {
                finish(&mut json, of, element.take());
                json.push(',');
            }
            other => {
                let (read, _) = element.get_or_insert_with(|| (String::new(), Quoted::No));
                read.push(other);
            }
        }
    }
    Some(json)
}

/// Whether an element of an array was in quotes: `NULL` is none without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoted {
    Yes,
    No,
}

/// Writes `element`, if there is one: an array may end where another did.
fn finish(json: &mut String, of: &Kind, element: Option<(String, Quoted)>) {
    match element {
        Some((none, Quoted::No)) if none == "NULL" => json.push_str("null"),
        Some((text, _)) => json.push_str(of.json(&text).get()),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;

    fn json(kind: &Kind, text: &str) -> String {
        kind.json(text).get().to_owned()
    }

    #[test]
    fn values_keep_their_type() {
        for (name, text, expected) in [
            ("bool", "t", "true"),
            ("bool", "f", "false"),
            ("int8", "-9007199254740993", "-9007199254740993"),
            ("numeric", "10.00", "10.00"),
            ("float8", "1e+30", "1e+30"),
            ("float8", "NaN", "\"NaN\""),
            ("numeric", "Infinity", "\"Infinity\""),
            ("jsonb", "{\"a\": [1]}", "{\"a\": [1]}"),
            ("text", "say \"hi\"\n", r#""say \"hi\"\n""#),
            ("uuid", "10", "\"10\""),
        ] {
            assert_eq!(json(&Kind::of(name), text), expected, "{name} {text}");
        }
        for hidden in ["bytea", "tsvector", "vector", "halfvec", "sparsevec"] {
            assert_eq!(Kind::of(hidden), Kind::Hidden);
            assert_eq!(Kind::of(hidden).listed(','), Kind::Hidden);
        }
        for number in ["int2", "int4", "oid", "float4"] {
            assert_eq!(Kind::of(number), Kind::Number);
        }
        assert_eq!(Kind::of("json"), Kind::Json);
    }

    #[test]
    fn arrays_read_as_postgresql_writes_them() {
        let texts = Kind::Text.listed(',');
        for (text, expected) in [
            ("{}", "[]"),
            (r#"{a,"b c",NULL,"NULL"}"#, r#"["a","b c",null,"NULL"]"#),
            (r#"{"a\"b\\","{x,y}",""}"#, r#"["a\"b\\","{x,y}",""]"#),
            ("{{a,b},{c,d}}", r#"[["a","b"],["c","d"]]"#),
            ("[0:1]={a,b}", r#"["a","b"]"#),
        ] {
            assert_eq!(json(&texts, text), expected, "{text}");
        }
        let numbers = Kind::Number.listed(',');
        assert_eq!(json(&numbers, "{1,2.5,NaN}"), r#"[1,2.5,"NaN"]"#);
        assert_eq!(json(&Kind::Flag.listed(','), "{t,f}"), "[true,false]");
        let documents = Kind::Json.listed(',');
        assert_eq!(json(&documents, r#"{"{\"a\": 1}"}"#), r#"[{"a": 1}]"#);
        let boxes = Kind::Text.listed(';');
        assert_eq!(
            json(&boxes, "{(1,1),(0,0);(2,2),(1,1)}"),
            r#"["(1,1),(0,0)","(2,2),(1,1)"]"#
        );
    }

    proptest::proptest! {
        #[test]
        fn whatever_the_text_there_is_a_value(text: String) {
            for kind in [Kind::Number, Kind::Json, Kind::Text, Kind::Text.listed(',')] {
                let value: serde_json::Value = serde_json::from_str(&json(&kind, &text)).unwrap();
                if kind == Kind::Text {
                    proptest::prop_assert_eq!(value, serde_json::Value::String(text.clone()));
                }
            }
        }

        #[test]
        fn an_array_of_texts_comes_back(texts: Vec<String>) {
            let quoted = texts.iter().map(|text| {
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            });
            let written = format!("{{{}}}", quoted.collect::<Vec<_>>().join(","));
            let read: Vec<String> =
                serde_json::from_str(&json(&Kind::Text.listed(','), &written)).unwrap();
            proptest::prop_assert_eq!(read, texts);
        }
    }
}
