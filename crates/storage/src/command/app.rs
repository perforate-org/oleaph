//! The names of apps, and the keys that are an app's own by its name.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};
use crate::span::{End, Prefix, Span, Spans};

/// The longest name an app may have, in bytes.
const MAX_NAME: usize = 63;

/// What the keys of every app's area begin with: [`AppName::area`].
const AREA: &[u8] = crate::group::APPS;

/// What the name of an app that stands in for another one for a pull request
/// has between the name of that and the number of the request.
const STEAD: &str = "-pr-";

/// Whether `bytes` spell a DNS label.
///
/// A label is 1 to 63 lowercase ASCII letters, digits and hyphens,
/// starting with a letter and not ending with a hyphen. App names follow
/// this rule, as do the names of spaces and of the places nodes stand
/// in.
#[must_use]
pub fn is_label(bytes: &[u8]) -> bool {
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    let allowed = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-';
    bytes.len() <= MAX_NAME
        && first.is_ascii_lowercase()
        && *last != b'-'
        && bytes.iter().all(allowed)
}

/// The name an app goes by within its space: a DNS label, as
/// [`is_label`] tells.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppName(Box<str>);

/// A name that is not an [`AppName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "an app name is 1 to 63 lowercase letters, digits and hyphens, \
     starting with a letter and not ending with a hyphen"
)]
pub struct BadAppName;

impl AppName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// For how long an app that stands in for another one for a pull request
    /// lasts after its last version was put.
    pub const STANDS: Duration = Duration::from_secs(14 * 24 * 60 * 60);
    /// The most that stand in for an app at once.
    pub const STAND_INS: usize = 10;

    /// What the name of the app begins with that stands in for this one,
    /// before the number of the pull request.
    fn stead(&self) -> String {
        format!("{}{STEAD}", self.0)
    }

    /// The app that stands in for this one for the pull request `number`, if
    /// its name is not too long for one: `shop-pr-12` does for `shop`.
    #[must_use]
    pub fn stand_in(&self, number: u64) -> Option<Self> {
        format!("{}{number}", self.stead()).parse().ok()
    }

    /// Whether this is the name of an app that stands in for `app`, unless it
    /// is one in its own right.
    #[must_use]
    pub fn stands_for(&self, app: &Self) -> bool {
        let number = self.0.strip_prefix(&app.stead());
        let number = number.and_then(|number| number.parse().ok());
        number.and_then(|number| app.stand_in(number)).as_ref() == Some(self)
    }

    /// The app that this one [stands in for](Self::stands_for), unless it is
    /// one in its own right.
    #[must_use]
    pub fn stood_for(&self) -> Option<Self> {
        let (app, _) = self.0.rsplit_once(STEAD)?;
        let app = app.parse().ok()?;
        self.stands_for(&app).then_some(app)
    }

    /// The keys the app keeps its own: those that begin with
    /// `app/<name>/`. A call of the app names its keys from there, and
    /// nothing but the app's calls writes them while it is installed.
    #[must_use]
    pub fn area(&self) -> Vec<u8> {
        [AREA, self.0.as_bytes(), b"/"].concat()
    }

    /// The keys of the app's [area](AppName::area).
    #[must_use]
    pub fn keys(&self) -> Spans {
        let area = self.area();
        let end = End::past_prefix(&area);
        Span::new(area, end).map_or(Spans::EMPTY, Spans::from)
    }

    /// What follows the app's [area](AppName::area) in `key`, if it lies
    /// there.
    pub(crate) fn within<'k>(&self, key: &'k [u8]) -> Option<&'k [u8]> {
        key.strip_prefix(AREA)?
            .strip_prefix(self.0.as_bytes())?
            .strip_prefix(b"/")
    }

    /// The name of the app whose area `key` lies in, if it lies in one.
    pub(crate) fn owning(key: &[u8]) -> Option<&str> {
        let name = key.get(AREA.len()..crate::group::area_end(key)?.checked_sub(1)?)?;
        std::str::from_utf8(name).ok()
    }

    /// Appends the name, length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, self.0.as_bytes()).map_err(Error::too_large)
    }

    /// Reads what [`AppName::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bytes = reader.bytes()?;
        if !is_label(bytes) {
            return Err(DecodeError::Invalid);
        }
        let name = std::str::from_utf8(bytes).map_err(|_| DecodeError::Invalid)?;
        Ok(Self(name.into()))
    }
}

impl FromStr for AppName {
    type Err = BadAppName;

    fn from_str(name: &str) -> Result<Self, BadAppName> {
        if is_label(name.as_bytes()) {
            Ok(Self(name.into()))
        } else {
            Err(BadAppName)
        }
    }
}

/// An app's name orders as its text does, so a map of apps finds one by
/// the text of a key of its area.
impl Borrow<str> for AppName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AppName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An app among all of a shard: those of the areas on it have names of their
/// own each.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Resident {
    area: Option<Prefix>,
    app: AppName,
}

impl Resident {
    /// `app` of `area`, or of the shard's own.
    pub(crate) fn new(area: Option<&Prefix>, app: &AppName) -> Self {
        Self {
            area: area.cloned(),
            app: app.clone(),
        }
    }

    /// Whether it is of an area.
    pub(crate) const fn is_housed(&self) -> bool {
        self.area.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::{AppName, BadAppName, is_label};

    #[test]
    fn names_are_labels() {
        for good in ["a", "shop", "eu-west-1", "a1", &"a".repeat(63)] {
            let name: AppName = good.parse().unwrap();
            assert_eq!(name.as_str(), good);
            assert_eq!(name.to_string(), good);
        }
        for bad in [
            "",
            "1a",
            "-a",
            "a-",
            "Shop",
            "a_b",
            "a.b",
            "ä",
            &"a".repeat(64),
        ] {
            assert_eq!(bad.parse::<AppName>(), Err(BadAppName), "{bad:?}");
            assert!(!is_label(bad.as_bytes()), "{bad:?}");
        }
    }

    #[test]
    fn a_stand_in_is_known_by_its_name() {
        let app = |name: &str| name.parse::<AppName>().unwrap();
        let shop = app("shop");
        assert_eq!(shop.stand_in(12), Some(app("shop-pr-12")));
        assert!(app("shop-pr-12").stands_for(&shop));
        assert_eq!(app("shop-pr-12").stood_for(), Some(shop.clone()));
        let nested = app("shop-pr-12-pr-3");
        assert_eq!(nested.stood_for(), Some(app("shop-pr-12")));
        for other in ["shop", "shop-pr-one", "shop-pr-012", "blog-pr-12"] {
            assert!(!app(other).stands_for(&shop), "{other}");
        }
        for own in ["shop", "shop-pr-one", "shop-pr-012", "shop-pr-"] {
            let stood_for = own.parse::<AppName>().ok().and_then(|own| own.stood_for());
            assert_eq!(stood_for, None, "{own}");
        }
        let long = app(&"a".repeat(58));
        assert!(long.stand_in(1).is_some());
        assert_eq!(long.stand_in(10), None);
        assert_eq!(AppName::STANDS.as_secs(), 1_209_600, "two weeks");
    }
}
