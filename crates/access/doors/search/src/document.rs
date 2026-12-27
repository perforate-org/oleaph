//! Documents, and what they are called.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

/// What a document of an index is called: 1 to [`Id::MOST`] bytes of
/// text without control characters. A document may give an integer, which is
/// the same as its digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(String);

/// Text that is no [`Id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("an id is an integer, or a string of 1 to 512 bytes without control characters")]
pub struct BadId;

impl Id {
    /// The longest an id may be, in bytes.
    pub const MOST: usize = 512;

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id that `value` gives.
    pub(crate) fn of(value: &Value) -> Result<Self, BadId> {
        match value {
            Value::String(text) => text.parse(),
            Value::Number(number) if number.is_i64() || number.is_u64() => {
                Ok(Self(number.to_string()))
            }
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::Array(_)
            | Value::Object(_) => Err(BadId),
        }
    }
}

impl FromStr for Id {
    type Err = BadId;

    fn from_str(text: &str) -> Result<Self, BadId> {
        let fits = (1..=Self::MOST).contains(&text.len());
        if fits && !text.contains(char::is_control) {
            Ok(Self(text.to_owned()))
        } else {
            Err(BadId)
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A document: a JSON object, kept to the letter as it was put, so its
/// numbers and the order of its fields stay.
#[derive(Debug, Clone)]
pub struct Document {
    id: Id,
    json: Box<RawValue>,
}

/// Why a body holds no documents.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Undocumented {
    #[error("the body is not JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the body holds no document")]
    Empty,
    #[error("document {0} is not a JSON object")]
    NoObject(usize),
    #[error("document {0} has no id")]
    Unnamed(usize),
    #[error("document {0}: {1}")]
    Misnamed(usize, BadId),
}

/// The field a document names itself by.
#[derive(Deserialize)]
struct Named {
    id: Option<Value>,
}

impl Document {
    /// The document called `id` that `stored` holds, if it holds JSON.
    #[must_use]
    pub fn read(id: Id, stored: Vec<u8>) -> Option<Self> {
        let json = RawValue::from_string(String::from_utf8(stored).ok()?).ok()?;
        Some(Self { id, json })
    }

    /// What it is called.
    #[must_use]
    pub const fn id(&self) -> &Id {
        &self.id
    }

    /// It, as JSON.
    #[must_use]
    pub fn as_json(&self) -> &str {
        self.json.get()
    }

    pub(crate) const fn raw(&self) -> &RawValue {
        &self.json
    }

    /// The documents `body` holds: those of an array, or one after another.
    pub(crate) fn all(body: &[u8]) -> Result<Vec<Self>, Undocumented> {
        let is_array = body.trim_ascii_start().starts_with(b"[");
        let documents: Vec<Box<RawValue>> = if is_array {
            serde_json::from_slice(body)?
        } else {
            serde_json::Deserializer::from_slice(body)
                .into_iter()
                .collect::<Result<_, _>>()?
        };
        if documents.is_empty() {
            return Err(Undocumented::Empty);
        }
        // People count documents from 1.
        (1..).zip(documents).map(Self::numbered).collect()
    }

    /// The document `json`, which is number `at` of its body.
    fn numbered((at, json): (usize, Box<RawValue>)) -> Result<Self, Undocumented> {
        if !json.get().starts_with('{') {
            return Err(Undocumented::NoObject(at));
        }
        let named: Named = serde_json::from_str(json.get())?;
        let id = named.id.ok_or(Undocumented::Unnamed(at))?;
        let id = Id::of(&id).map_err(|bad| Undocumented::Misnamed(at, bad))?;
        Ok(Self { id, json })
    }
}
