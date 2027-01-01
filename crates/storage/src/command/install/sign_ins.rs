//! The apps whose sign-ins a space takes.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{Said, from_hex, to_hex};

use crate::command::app::AppName;
use crate::error::{Error, Result};
use crate::group;
use crate::span::{Prefix, SpaceId};

/// Where a space's keys are: the key space they lie in, and which of its keys
/// are the space's, if it shares its shards with others.
///
/// It names the space for as long as there is one, whichever shard holds its
/// keys, and no other space goes by it later. Written as the number of the key
/// space, and `+` with the start of the space's keys in hexadecimal if it
/// shares it: `7`, or `1+000000000000002a01`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Whereabouts {
    space: SpaceId,
    area: Option<Prefix>,
}

/// An app that signs people in, by where it is: `7/id`, or
/// `1+000000000000002a01/id`.
///
/// It writes each [word](oleaph_crypto::Word) it gives among its keys, under
/// [`SignInApp::leaf`], where the committee of its shard attests it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SignInApp {
    place: Whereabouts,
    app: AppName,
}

/// The apps whose sign-ins a space takes: none until a controller names some.
///
/// Written as the apps, separated by spaces, or `none`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignIns(BTreeSet<SignInApp>);

/// Text that names no [`SignIns`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "apps that sign people in are written <place>/<app>, {MOST} at most, \
     separated by spaces, or none",
    MOST = SignIns::MOST
)]
pub struct BadSignIns;

/// What the leaf of a word says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Given {
    /// The app gave it.
    Stands,
    /// The app took it back.
    Withdrawn,
}

impl Given {
    /// What a leaf holds.
    #[must_use]
    pub const fn leaf(self) -> &'static [u8] {
        match self {
            Self::Stands => &[1],
            Self::Withdrawn => &[2],
        }
    }

    /// What the leaf that holds `value` says, if it is one.
    #[must_use]
    pub fn read(value: &[u8]) -> Option<Self> {
        [Self::Stands, Self::Withdrawn]
            .into_iter()
            .find(|given| given.leaf() == value)
    }
}

impl Whereabouts {
    /// The keys of `space`, or those of `area` alone.
    #[must_use]
    pub const fn new(space: SpaceId, area: Option<Prefix>) -> Self {
        Self { space, area }
    }

    /// The key space.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// Its bytes, which a word names it by: the key space, `u32`, then the area,
    /// as [`Prefix::put`] says.
    ///
    /// # Errors
    ///
    /// When the area's prefix is too long to count.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let mut out = self.space.get().to_le_bytes().to_vec();
        Prefix::put(self.area.as_ref(), &mut out).map_err(Error::too_large)?;
        Ok(out)
    }

    /// Which of the key space's keys are the space's, if it shares it.
    #[must_use]
    pub const fn area(&self) -> Option<&Prefix> {
        self.area.as_ref()
    }

    /// What has the [bytes](Whereabouts::bytes) `bytes`, if anything does.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let place = Self::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(place)
    }

    /// Reads what [`Whereabouts::bytes`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        Ok(Self::new(space, Prefix::read(reader)?))
    }
}

impl SignInApp {
    /// The app called `app` of the space at `place`.
    #[must_use]
    pub const fn new(place: Whereabouts, app: AppName) -> Self {
        Self { place, app }
    }

    /// Where its space's keys are.
    #[must_use]
    pub const fn place(&self) -> &Whereabouts {
        &self.place
    }

    /// Its bytes, which its words name it by: the place, then its name.
    ///
    /// # Errors
    ///
    /// When a part is too long to count.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let mut out = self.place.bytes()?;
        self.app.encode(&mut out)?;
        Ok(out)
    }

    /// The app whose [bytes](SignInApp::bytes) `bytes` are, if they are some.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let app = Self::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(app)
    }

    /// Reads what [`SignInApp::bytes`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let place = Whereabouts::decode(reader)?;
        Ok(Self::new(place, AppName::decode(reader)?))
    }

    /// The key that says whether it [said](Given) `said`.
    #[must_use]
    pub fn leaf(&self, said: &Said) -> Vec<u8> {
        let own = [self.app.area(), group::word(&said.name())].concat();
        match &self.place.area {
            None => own,
            Some(area) => area.key(&own),
        }
    }
}

impl SignIns {
    /// No app at all.
    pub const NONE: Self = Self(BTreeSet::new());

    /// How many a space may name.
    pub const MOST: usize = 16;

    /// The longest a word may last from when a space first sees it: an app renews
    /// its words while the person is there, so a key that someone stole from a
    /// browser that is used no more is soon of no use.
    pub const LONGEST: Duration = Duration::from_secs(2 * 86_400);

    /// Whether `app` is one of them.
    #[must_use]
    pub fn admit(&self, app: &SignInApp) -> bool {
        self.0.contains(app)
    }

    /// Appends `count u32 | app*`, in order.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for app in &self.0 {
            out.extend(app.bytes()?);
        }
        Ok(())
    }

    /// Reads what [`SignIns::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut apps = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let app = SignInApp::decode(reader)?;
            if apps.last().is_some_and(|last| *last >= app) || apps.len() >= Self::MOST {
                return Err(DecodeError::Invalid);
            }
            let _new = apps.insert(app);
        }
        Ok(Self(apps))
    }
}

impl fmt::Display for Whereabouts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.space.get())?;
        let mut area = self.area.iter().map(|area| to_hex(&area.key(&[])));
        area.try_for_each(|area| write!(f, "+{area}"))
    }
}

impl FromStr for Whereabouts {
    type Err = BadSignIns;

    fn from_str(text: &str) -> Result<Self, BadSignIns> {
        let (space, area) = match text.split_once('+') {
            None => (text, None),
            Some((space, area)) => {
                let area = from_hex(area).filter(|area| !area.is_empty());
                (space, Some(Prefix::new(area.ok_or(BadSignIns)?)))
            }
        };
        let space = space.parse().map_err(|_| BadSignIns)?;
        Ok(Self::new(SpaceId::new(space), area))
    }
}

impl fmt::Display for SignInApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.place, self.app)
    }
}

impl FromStr for SignInApp {
    type Err = BadSignIns;

    fn from_str(text: &str) -> Result<Self, BadSignIns> {
        let (place, app) = text.split_once('/').ok_or(BadSignIns)?;
        Ok(Self::new(
            place.parse()?,
            app.parse().map_err(|_| BadSignIns)?,
        ))
    }
}

impl fmt::Display for SignIns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let listed: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        f.write_str(&listed.join(" "))
    }
}

impl FromStr for SignIns {
    type Err = BadSignIns;

    fn from_str(text: &str) -> Result<Self, BadSignIns> {
        if text.trim() == "none" {
            return Ok(Self::NONE);
        }
        let apps = text.split_whitespace().map(str::parse);
        let apps = apps.collect::<Result<BTreeSet<SignInApp>, _>>()?;
        if (1..=Self::MOST).contains(&apps.len()) {
            Ok(Self(apps))
        } else {
            Err(BadSignIns)
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::{Algorithm, Delegation, Said, SigningKey};

    use super::{BadSignIns, Given, SignInApp, SignIns, Whereabouts};
    use crate::span::{Prefix, SpaceId};

    fn decoded(bytes: &[u8]) -> Result<SignIns, DecodeError> {
        let mut reader = Reader::new(bytes);
        let apps = SignIns::decode(&mut reader)?;
        reader.finish().map(|()| apps)
    }

    #[test]
    fn sign_ins_are_a_list_or_none() {
        let listed: SignIns = "7/id 1+2a01/id".parse().unwrap();
        assert_eq!(listed.to_string(), "1+2a01/id 7/id");
        let shared = Whereabouts::new(SpaceId::new(1), Some(Prefix::new([0x2A, 1])));
        let app = SignInApp::new(shared, "id".parse().unwrap());
        assert!(listed.admit(&app));
        assert!(!listed.admit(&"1/id".parse().unwrap()));
        assert!(!listed.admit(&"7/other".parse().unwrap()));
        assert_eq!("none".parse(), Ok(SignIns::NONE));
        assert_eq!(SignIns::NONE.to_string(), "none");
        for bad in ["", "7", "x/id", "7/", "7+/id", "7+2/id", "none 7/id"] {
            assert_eq!(bad.parse::<SignIns>(), Err(BadSignIns), "{bad:?}");
        }
    }

    #[test]
    fn a_space_takes_the_sign_ins_of_so_many() {
        let many = |count| {
            let apps = (0..count).map(|nth| format!("{nth}/id"));
            apps.collect::<Vec<_>>().join(" ")
        };
        let most: SignIns = many(SignIns::MOST).parse().unwrap();
        let mut out = Vec::new();
        most.encode(&mut out).unwrap();
        assert_eq!(decoded(&out), Ok(most));
        assert_eq!(many(17).parse::<SignIns>(), Err(BadSignIns));
    }

    #[test]
    fn sign_ins_round_trip_in_order_only() {
        let one: SignIns = "7/id".parse().unwrap();
        let mut out = Vec::new();
        one.encode(&mut out).unwrap();
        let twice = [&2_u32.to_le_bytes(), &out[4..], &out[4..]].concat();
        assert_eq!(decoded(&out), Ok(one));
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid));
    }

    #[test]
    fn an_app_reads_from_its_bytes_alone() {
        let app: SignInApp = "1+2a01/id".parse().unwrap();
        let mut bytes = app.bytes().unwrap();
        assert_eq!(SignInApp::read(&bytes), Some(app));
        bytes.push(0);
        assert_eq!(SignInApp::read(&bytes), None);
    }

    #[test]
    fn a_word_lies_among_the_keys_of_its_app() {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]).verifying_key();
        let said = Said::new(Vec::new(), [7; 32], Delegation::new(key, 100));
        let own: SignInApp = "7/id".parse().unwrap();
        let leaf = own.leaf(&said);
        assert!(own.app.keys().contains(&leaf));
        assert!(leaf.ends_with(&said.name()));
        let shared: SignInApp = "1+2a01/id".parse().unwrap();
        assert_eq!(shared.leaf(&said), [&[0x2A, 1], leaf.as_slice()].concat());
    }

    #[test]
    fn a_leaf_says_what_became_of_its_word() {
        for given in [Given::Stands, Given::Withdrawn] {
            assert_eq!(Given::read(given.leaf()), Some(given));
        }
        for other in [&[][..], &[0], &[3], &[1, 1]] {
            assert_eq!(Given::read(other), None);
        }
    }
}
