//! What a key is limited to.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::name::IndexName;

/// Which indexes a key is for: those of some names, or that begin with some.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub(crate) struct Names(Vec<Name>);

/// One name, or the start of many.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Name {
    Is(IndexName),
    Begins(String),
}

/// Text that names no indexes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("indexes are named, or the start of their names is, with a * after it, not {0:?}")]
pub(crate) struct BadNames(String);

impl Names {
    /// Those of every name.
    pub(crate) fn every() -> Self {
        Self(vec![Name::Begins(String::new())])
    }

    pub(crate) fn has(&self, index: &IndexName) -> bool {
        self.0.iter().any(|name| match name {
            Name::Is(name) => name == index,
            Name::Begins(start) => index.as_str().starts_with(start.as_str()),
        })
    }
}

impl TryFrom<Vec<String>> for Names {
    type Error = BadNames;

    fn try_from(names: Vec<String>) -> Result<Self, BadNames> {
        let read = |name: String| Name::read(&name).ok_or(BadNames(name));
        names
            .into_iter()
            .map(read)
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl From<Names> for Vec<String> {
    fn from(names: Names) -> Self {
        names.0.iter().map(Name::to_string).collect()
    }
}

impl Name {
    fn read(text: &str) -> Option<Self> {
        let Some(start) = text.strip_suffix('*') else {
            return text.parse().ok().map(Self::Is);
        };
        // It is the start of some name if it is one with a letter after it.
        let is_start = format!("{start}a").parse::<IndexName>().is_ok();
        is_start.then(|| Self::Begins(start.to_owned()))
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Is(name) => name.fmt(f),
            Self::Begins(start) => write!(f, "{start}*"),
        }
    }
}

/// What a narrowed key is limited to, beside what its key is and to searches
/// alone. A limit that is not known is not passed over: the key is none.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    /// The indexes it searches.
    indexes: Option<Names>,
    /// What holds of every document it finds, as a search's own filter.
    filter: Option<String>,
    /// When it ends, in seconds since 1970.
    expires: Option<u64>,
}

impl Limits {
    /// The limits that `text`, JSON in base64url, says.
    pub(crate) fn read(text: &str) -> Option<Self> {
        let json = URL_SAFE_NO_PAD.decode(text).ok()?;
        serde_json::from_slice(&json).ok()
    }

    pub(crate) const fn indexes(&self) -> Option<&Names> {
        self.indexes.as_ref()
    }

    pub(crate) fn filter(&self) -> Option<&str> {
        self.filter.as_deref()
    }

    pub(crate) const fn expires(&self) -> Option<u64> {
        self.expires
    }
}

#[cfg(test)]
mod tests {
    use super::{BadNames, Names};

    fn names(names: &[&str]) -> Result<Names, BadNames> {
        let names = names.iter().map(|&name| name.to_owned());
        names.collect::<Vec<_>>().try_into()
    }

    #[test]
    fn indexes_are_named_whole_or_by_how_they_begin() {
        let some = names(&["goods", "dev-*"]).unwrap();
        let has = |name: &str| some.has(&name.parse().unwrap());
        assert!(has("goods") && has("dev-goods"));
        assert!(!has("goods-2") && !has("dev") && !has("a-dev-goods"));
        assert_eq!(Vec::from(some), ["goods", "dev-*"]);
        assert!(Names::every().has(&"goods".parse().unwrap()));
        assert_eq!(names(&["*"]), Ok(Names::every()));
        assert!(!names(&[]).unwrap().has(&"goods".parse().unwrap()));
        for bad in ["", "Goods", "a*b", "**", "-*", "goods-"] {
            assert_eq!(names(&[bad]), Err(BadNames(bad.to_owned())), "{bad}");
        }
    }
}
