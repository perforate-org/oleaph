//! Whose logs they are, and the folder they lie in.

use std::fmt::{self, Display, Formatter};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Where apps run whose names are unique among them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Place {
    /// The space with this id, in all of its shards.
    Space(u64),
    /// Of a shard that many share, the part whose keys start with `prefix`.
    Area {
        /// The id of the shard.
        shard: u64,
        /// What the keys start with.
        prefix: Box<[u8]>,
    },
}

/// A space as its id, and an area as the shard's id, a hyphen and the prefix
/// in hexadecimal.
impl Display for Place {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Space(id) => write!(f, "{id}"),
            Self::Area { shard, prefix } => {
                write!(f, "{shard}-")?;
                prefix.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
            }
        }
    }
}

/// No [`Place`] is written so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a place where apps run")]
#[non_exhaustive]
pub struct BadPlace;

/// Reads what [`Display`] writes.
impl FromStr for Place {
    type Err = BadPlace;

    fn from_str(text: &str) -> Result<Self, BadPlace> {
        let number = |digits: &str| digits.parse().map_err(|_| BadPlace);
        let place = match text.split_once('-') {
            None => Self::Space(number(text)?),
            Some((shard, digits)) => Self::Area {
                shard: number(shard)?,
                prefix: unhex(digits).ok_or(BadPlace)?,
            },
        };
        let is_so = place.to_string() == text;
        is_so.then_some(place).ok_or(BadPlace)
    }
}

/// The bytes that `digits` are in hexadecimal.
fn unhex(digits: &str) -> Option<Box<[u8]>> {
    let digits = digits.chars().map(|digit| digit.to_digit(16));
    let digits: Vec<u32> = digits.collect::<Option<_>>()?;
    let byte = |pair: &[u32]| {
        let value = pair.iter().fold(0_u32, |value, digit| {
            value.saturating_mul(16).saturating_add(*digit)
        });
        u8::try_from(value).ok()
    };
    digits.chunks(2).map(byte).collect()
}

/// An app of a space, its database, or the node itself, which logs are kept
/// for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner(Whose);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Whose {
    App(Place, Box<str>),
    Database(Place),
    Node,
}

impl Owner {
    /// What stands for a space's database among the names of its apps: none has
    /// a name like it.
    pub const DATABASE: &str = "@database";

    /// What the node itself is called, which is of no space.
    pub const NODE: &str = "@node";

    /// The app `app` that runs in `place`; `None` when `app` is not made of
    /// lowercase letters, digits and hyphens alone, as the name of an app is:
    /// it names a folder.
    #[must_use]
    pub fn new(place: Place, app: &str) -> Option<Self> {
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        let named = !app.is_empty() && app.bytes().all(allowed);
        named.then(|| Self(Whose::App(place, app.into())))
    }

    /// The database of the space whose apps run in `place`, which is asked
    /// statements.
    #[must_use]
    pub const fn database(place: Place) -> Self {
        Self(Whose::Database(place))
    }

    /// The node itself, to which things happen.
    #[must_use]
    pub const fn node() -> Self {
        Self(Whose::Node)
    }

    /// The one in `place` whose folder is `folder`.
    pub(crate) fn within(place: Place, folder: &str) -> Option<Self> {
        if folder == Self::DATABASE {
            Some(Self::database(place))
        } else {
            Self::new(place, folder)
        }
    }

    /// Where it runs; `None` for the node.
    #[must_use]
    pub const fn place(&self) -> Option<&Place> {
        match &self.0 {
            Whose::App(place, _) | Whose::Database(place) => Some(place),
            Whose::Node => None,
        }
    }

    /// The name of the app, [`Owner::DATABASE`] or [`Owner::NODE`].
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.0 {
            Whose::App(_, app) => app,
            Whose::Database(_) => Self::DATABASE,
            Whose::Node => Self::NODE,
        }
    }

    /// The folder of its files, in `dir`.
    pub(crate) fn folder(&self, dir: &Path) -> PathBuf {
        let place = self.place().map(ToString::to_string);
        let within = place.map_or_else(|| dir.to_owned(), |place| dir.join(place));
        within.join(self.name())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{BadPlace, Owner, Place};

    #[test]
    fn a_name_leads_out_of_no_folder() {
        for name in ["", "..", "a/b", "A", "a.b", "a\\b", "a_b"] {
            assert_eq!(Owner::new(Place::Space(1), name), None, "{name}");
        }
        let place = Place::Space(7);
        let owner = Owner::new(place.clone(), "shop-2").unwrap();
        assert_eq!((owner.place(), owner.name()), (Some(&place), "shop-2"));
        assert_eq!(owner.folder(Path::new("logs")), Path::new("logs/7/shop-2"));
        assert_eq!(Owner::within(place, "shop-2"), Some(owner));
    }

    #[test]
    fn a_database_has_a_folder_of_its_own() {
        let place = Place::Space(7);
        let owner = Owner::database(place.clone());
        assert_eq!((owner.place(), owner.name()), (Some(&place), "@database"));
        let folder = owner.folder(Path::new("logs"));
        assert_eq!(folder, Path::new("logs/7/@database"));
        assert_eq!(
            Owner::new(place.clone(), "@database"),
            None,
            "no app is called that"
        );
        assert_eq!(Owner::within(place, "@database"), Some(owner));
    }

    #[test]
    fn a_place_reads_as_it_is_written() {
        let area = |prefix: &[u8]| Place::Area {
            shard: 90,
            prefix: prefix.into(),
        };
        let places = [
            (Place::Space(7), "7"),
            (area(&[0, 0x1f, 0xa0]), "90-001fa0"),
            (area(&[]), "90-"),
        ];
        for (place, text) in places {
            assert_eq!(place.to_string(), text);
            assert_eq!(text.parse(), Ok(place));
        }
        for text in [
            "", "-", "07", "x", "90-1", "90-1F", "90-0g", "+7-00", "7-00-1",
        ] {
            assert_eq!(text.parse::<Place>(), Err(BadPlace), "{text}");
        }
    }

    #[test]
    fn a_node_is_of_no_space() {
        let owner = Owner::node();
        assert_eq!((owner.place(), owner.name()), (None, "@node"));
        assert_eq!(owner.folder(Path::new("logs")), Path::new("logs/@node"));
        assert_eq!(Owner::within(Place::Space(7), "@node"), None);
    }
}
