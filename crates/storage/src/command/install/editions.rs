//! The versions of an app a space keeps: the one it runs, those it ran
//! before, and those it is only tried with.
//!
//! A version kept beside the one that runs is shown at an address of its
//! own, where it reads the app's keys and writes none, and becomes the one
//! that runs by one command ([`Install::Switch`](super::Install::Switch)),
//! its body sent once. That goes back as well as forward.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

use super::AppName;
use crate::command::body::{Digest, Release, Writing};

/// The bytes of a version's digest that name it.
const NAMING: usize = 6;

/// The digits those bytes are written with.
const DIGITS: usize = 2 * NAMING;

/// A version of an app, as people name it: the first 12 hexadecimal digits
/// of its body's digest. An app keeps so few that these tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition([u8; NAMING]);

/// The text names no version of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a version of an app: 12 hexadecimal digits, in lower case")]
#[non_exhaustive]
pub struct BadEdition;

impl Edition {
    /// The version whose body is of `digest`.
    #[must_use]
    pub fn of(digest: Digest) -> Self {
        let mut naming = [0; NAMING];
        for (to, from) in naming.iter_mut().zip(digest.bytes()) {
            *to = *from;
        }
        Self(naming)
    }

    /// Appends its bytes.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }

    /// Reads what [`Edition::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

impl fmt::Display for Edition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for Edition {
    type Err = BadEdition;

    fn from_str(text: &str) -> Result<Self, BadEdition> {
        let mut digits = text.bytes().map(|digit| match digit {
            b'0'..=b'9' => Some(digit.wrapping_sub(b'0')),
            b'a'..=b'f' => Some(digit.wrapping_sub(b'a').wrapping_add(10)),
            _ => None,
        });
        let mut naming = [0; NAMING];
        for byte in &mut naming {
            let (Some(Some(high)), Some(Some(low))) = (digits.next(), digits.next()) else {
                return Err(BadEdition);
            };
            *byte = high.wrapping_mul(16).wrapping_add(low);
        }
        match digits.next() {
            None => Ok(Self(naming)),
            Some(_) => Err(BadEdition),
        }
    }
}

/// An app as whoever asks for it names it: the version it runs, or one
/// kept beside that.
///
/// Its text form is a DNS label: the app's name, or `0<version>-<app>`,
/// which no app's name is, as that starts with a letter. The label of an
/// app whose name is too long for that has more than the 63 bytes a host
/// name lets one have.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Shown {
    app: AppName,
    edition: Option<Edition>,
}

/// The text names no version of any app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an app, nor a version of one: `<app>`, or `0<version>-<app>`")]
#[non_exhaustive]
pub struct BadShown;

impl Shown {
    /// The version `edition` of `app`, which it keeps beside the one it
    /// runs.
    #[must_use]
    pub const fn beside(app: AppName, edition: Edition) -> Self {
        Self {
            app,
            edition: Some(edition),
        }
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The version, unless it is the one the app runs.
    #[must_use]
    pub const fn edition(&self) -> Option<Edition> {
        self.edition
    }

    /// The app and the version, as [`Shown::app`] and [`Shown::edition`]
    /// tell them.
    pub(crate) fn into_parts(self) -> (AppName, Option<Edition>) {
        (self.app, self.edition)
    }
}

impl From<AppName> for Shown {
    fn from(app: AppName) -> Self {
        Self { app, edition: None }
    }
}

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.edition {
            Some(edition) => write!(f, "0{edition}-{}", self.app),
            None => write!(f, "{}", self.app),
        }
    }
}

impl FromStr for Shown {
    type Err = BadShown;

    fn from_str(label: &str) -> Result<Self, BadShown> {
        let Some(beside) = label.strip_prefix('0') else {
            return label.parse().map(AppName::into).map_err(|_| BadShown);
        };
        let (edition, rest) = beside.split_at_checked(DIGITS).ok_or(BadShown)?;
        let app = rest.strip_prefix('-').ok_or(BadShown)?;
        Ok(Self::beside(
            app.parse().map_err(|_| BadShown)?,
            edition.parse().map_err(|_| BadShown)?,
        ))
    }
}

/// How a version of an app comes to its space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a version runs or it does not, and what installs one has to say which"
)]
pub enum Debut {
    /// It is the one the app runs from now on.
    Live,
    /// It is kept beside the one the app runs, to be tried.
    Trial,
}

/// The tag of [`Debut::Live`].
const LIVE: u8 = 0;
/// The tag of [`Debut::Trial`].
const TRIAL: u8 = 1;

impl Debut {
    /// Appends its tag.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Live => LIVE,
            Self::Trial => TRIAL,
        });
    }

    /// Reads what [`Debut::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is no tag of one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LIVE => Ok(Self::Live),
            TRIAL => Ok(Self::Trial),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How far an app that is installed came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "an app takes calls or it does not yet"
)]
pub enum Start {
    /// It is set up, and takes calls.
    Running,
    /// Its setup has yet to run on the shard that holds its first key, and it
    /// takes no call before: as the install of this number, which tells it
    /// from those before and after.
    Starting(u64),
}

/// The tag of [`Start::Running`].
const RUNNING: u8 = 0;
/// The tag of [`Start::Starting`].
const STARTING: u8 = 1;

/// The versions of an app that is installed, by the digests of their
/// bodies.
///
/// It keeps [`Editions::BEFORE`] that it ran before the one it runs, the
/// last first, and [`Editions::TRIED`] others, the last to come first.
/// One it went back from is among the others: going back again goes on to
/// the one before, never to the one that was wrong.
///
/// With them goes the format that whichever runs writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editions {
    start: Start,
    writing: Writing,
    live: Digest,
    before: Vec<Digest>,
    tried: Vec<Digest>,
}

impl Editions {
    /// How many versions an app ran before are kept. Every member of a
    /// Byzantine fault tolerant shard holds the body of each.
    pub const BEFORE: usize = 3;

    /// How many versions an app does not run, and did not run last, are
    /// kept.
    pub const TRIED: usize = 3;

    /// Those of an app that runs the version of `live` and never ran
    /// another.
    #[must_use]
    pub const fn new(live: Digest) -> Self {
        Self {
            start: Start::Running,
            writing: Writing::FIRST,
            live,
            before: Vec::new(),
            tried: Vec::new(),
        }
    }

    /// The same of the app once it came as far as `start`.
    #[must_use]
    pub fn at(self, start: Start) -> Self {
        Self { start, ..self }
    }

    /// How far the app came.
    #[must_use]
    pub const fn start(&self) -> Start {
        self.start
    }

    /// The same, which write their data as `writing` says.
    #[must_use]
    pub fn writes(self, writing: Writing) -> Self {
        Self { writing, ..self }
    }

    /// The format that the app writes its data in, and since when.
    #[must_use]
    pub const fn writing(&self) -> Writing {
        self.writing
    }

    /// The version of the app that a call which names `edition`, or none,
    /// runs.
    #[must_use]
    pub fn release(&self, edition: Option<Edition>) -> Option<Release> {
        let digest = self.shown(edition)?;
        Some(Release::new(digest, self.writing.format()))
    }

    /// The version the app runs.
    #[must_use]
    pub const fn live(&self) -> Digest {
        self.live
    }

    /// Those it ran before, the last first.
    #[must_use]
    pub fn before(&self) -> &[Digest] {
        &self.before
    }

    /// Those that are only tried, or that it went back from, the last to
    /// come first.
    #[must_use]
    pub fn tried(&self) -> &[Digest] {
        &self.tried
    }

    /// Every one, the one it runs first.
    pub fn all(&self) -> impl Iterator<Item = Digest> + '_ {
        std::iter::once(self.live)
            .chain(self.before.iter().copied())
            .chain(self.tried.iter().copied())
    }

    /// The one `edition` names, if it is kept.
    #[must_use]
    pub fn named(&self, edition: Edition) -> Option<Digest> {
        self.all().find(|digest| Edition::of(*digest) == edition)
    }

    /// The one that `edition` names, or that it runs when that names none.
    #[must_use]
    pub fn shown(&self, edition: Option<Edition>) -> Option<Digest> {
        edition.map_or(Some(self.live), |edition| self.named(edition))
    }

    /// Takes in the version of `digest`, as `debut` says. One it keeps
    /// already as that says changes nothing, and so does a trial of one it
    /// ran before.
    pub fn take(&mut self, digest: Digest, debut: Debut) {
        match debut {
            Debut::Live => self.run(digest),
            Debut::Trial if self.all().any(|kept| kept == digest) => {}
            Debut::Trial => {
                self.tried.insert(0, digest);
                self.tried.truncate(Self::TRIED);
            }
        }
    }

    /// Runs the version of `digest` from now on: whether it is kept. It
    /// goes back to one it ran before, and the one it ran, and those it ran
    /// after that one, are among those tried from then on.
    pub fn switch(&mut self, digest: Digest) -> bool {
        if let Some(back) = self.before.iter().position(|kept| *kept == digest) {
            let mut tried = vec![std::mem::replace(&mut self.live, digest)];
            tried.extend(self.before.drain(..=back).take(back));
            tried.append(&mut self.tried);
            self.tried = tried;
            self.tried.truncate(Self::TRIED);
            self.writing = self.writing.stamped();
            return true;
        }
        let kept = self.all().any(|kept| kept == digest);
        if kept {
            self.run(digest);
        }
        kept
    }

    /// Runs the version of `digest`, and keeps the one it ran as the last
    /// before it.
    fn run(&mut self, digest: Digest) {
        if self.live == digest {
            return;
        }
        for kept in [&mut self.before, &mut self.tried] {
            kept.retain(|other| *other != digest);
        }
        self.writing = self.writing.stamped();
        let left = std::mem::replace(&mut self.live, digest);
        self.before.insert(0, left);
        self.before.truncate(Self::BEFORE);
    }

    /// Appends `0`, or `1 | number u64` of an app that is starting, what
    /// [`Writing::encode`] writes, and `digest | count u8 | digest* |
    /// count u8 | digest*`: the one it runs, those before and those tried.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self.start {
            Start::Running => out.push(RUNNING),
            Start::Starting(number) => {
                out.push(STARTING);
                out.extend_from_slice(&number.to_le_bytes());
            }
        }
        self.writing.encode(out);
        self.live.encode(out);
        for kept in [&self.before, &self.tried] {
            // Each is a handful at most.
            out.push(u8::try_from(kept.len()).unwrap_or(u8::MAX));
            for digest in kept {
                digest.encode(out);
            }
        }
    }

    /// Reads what [`Editions::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or names more than are kept or one twice.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let start = match reader.read::<u8>()? {
            RUNNING => Start::Running,
            STARTING => Start::Starting(reader.read()?),
            other => return Err(DecodeError::Tag(other)),
        };
        let writing = Writing::decode(reader)?;
        let live = Self::new(Digest::decode(reader)?);
        let mut editions = live.at(start).writes(writing);
        for _ in 0..few(reader, Self::BEFORE)? {
            let digest = editions.another(reader)?;
            editions.before.push(digest);
        }
        for _ in 0..few(reader, Self::TRIED)? {
            let digest = editions.another(reader)?;
            editions.tried.push(digest);
        }
        Ok(editions)
    }

    /// Reads the digest of one it does not hold yet.
    fn another(&self, reader: &mut Reader<'_>) -> Result<Digest, DecodeError> {
        let digest = Digest::decode(reader)?;
        if self.all().any(|kept| kept == digest) {
            return Err(DecodeError::Invalid);
        }
        Ok(digest)
    }
}

/// Reads a count of `most` at most.
fn few(reader: &mut Reader<'_>, most: usize) -> Result<usize, DecodeError> {
    let count = usize::from(reader.read::<u8>()?);
    if count > most {
        return Err(DecodeError::Invalid);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Debut, Edition, Editions, Shown, Start, Writing};
    use crate::command::body::Digest;

    fn digest(byte: u8) -> Digest {
        Digest::component(&[byte])
    }

    fn of(live: u8, before: &[u8], tried: &[u8]) -> Editions {
        Editions {
            start: Start::Running,
            live: digest(live),
            before: before.iter().copied().map(digest).collect(),
            tried: tried.iter().copied().map(digest).collect(),
            writing: Writing::FIRST,
        }
    }

    /// The same versions, whatever changed before they were so.
    fn versions(editions: &Editions) -> Editions {
        editions.clone().writes(Writing::FIRST)
    }

    fn installed(versions: &[u8]) -> Editions {
        let mut editions = Editions::new(digest(versions[0]));
        for version in &versions[1..] {
            editions.take(digest(*version), Debut::Live);
        }
        editions
    }

    //= docs/apps.md#try-a-version-and-go-back
    //# Of each app a space keeps the version that runs, the last three that
    //# ran before it, and the last three that were tried.
    #[test]
    fn those_it_ran_last_are_kept() {
        assert_eq!(versions(&installed(&[1])), of(1, &[], &[]));
        assert_eq!(
            versions(&installed(&[1, 2, 3, 4, 5])),
            of(5, &[4, 3, 2], &[])
        );
        assert_eq!(
            versions(&installed(&[1, 1])),
            of(1, &[], &[]),
            "it ran already"
        );
        assert_eq!(versions(&installed(&[1, 2, 3, 1])), of(1, &[3, 2], &[]));
    }

    #[test]
    fn one_tried_runs_only_once_switched_to() {
        let mut editions = installed(&[1, 2]);
        for tried in [3, 4, 5, 6, 1, 2, 6] {
            editions.take(digest(tried), Debut::Trial);
        }
        assert_eq!(versions(&editions), of(2, &[1], &[6, 5, 4]));
        assert!(editions.switch(digest(5)));
        assert_eq!(versions(&editions), of(5, &[2, 1], &[6, 4]));
        assert!(!editions.switch(digest(3)), "it is kept no more");
        assert!(editions.switch(digest(5)), "it runs already");
        assert_eq!(versions(&editions), of(5, &[2, 1], &[6, 4]));
        editions.take(digest(4), Debut::Live);
        assert_eq!(versions(&editions), of(4, &[5, 2, 1], &[6]));
    }

    #[test]
    fn going_back_goes_on_to_older_ones() {
        let mut editions = installed(&[1, 2, 3, 4]);
        assert!(editions.switch(digest(3)));
        assert_eq!(versions(&editions), of(3, &[2, 1], &[4]));
        assert!(editions.switch(digest(1)), "past the one before");
        assert_eq!(versions(&editions), of(1, &[], &[3, 2, 4]));
        editions.take(digest(5), Debut::Live);
        assert_eq!(versions(&editions), of(5, &[1], &[3, 2, 4]));
        assert!(editions.switch(digest(1)));
        assert_eq!(versions(&editions), of(1, &[], &[5, 3, 2]));
    }

    #[test]
    fn a_version_is_named_by_how_its_digest_starts() {
        let editions = of(1, &[2], &[3]);
        for version in [1, 2, 3] {
            let named = Edition::of(digest(version));
            assert!(digest(version).hex().starts_with(&named.to_string()));
            assert_eq!(editions.named(named), Some(digest(version)));
            assert_eq!(editions.shown(Some(named)), Some(digest(version)));
        }
        assert_eq!(editions.named(Edition::of(digest(4))), None);
        assert_eq!(editions.shown(None), Some(digest(1)));
        assert_eq!(editions.before(), [digest(2)]);
        assert_eq!(editions.tried(), [digest(3)]);
    }

    #[test]
    fn a_version_beside_is_a_label_no_app_has() {
        let shown: Shown = "00123456789ab-shop".parse().unwrap();
        assert_eq!(shown.app().as_str(), "shop");
        assert_eq!(shown.edition().unwrap().to_string(), "0123456789ab");
        assert_eq!(shown.to_string(), "00123456789ab-shop");
        let live: Shown = "shop-0".parse().unwrap();
        assert_eq!((live.app().as_str(), live.edition()), ("shop-0", None));
        for bad in [
            "",
            "0",
            "0shop",
            "10123456789ab-shop",
            "0123456789ab-shop",
            "00123456789ab",
            "00123456789ab-",
            "00123456789abxshop",
            "00123456789AB-shop",
            "00123456789ag-shop",
        ] {
            assert!(bad.parse::<Shown>().is_err(), "{bad}");
        }
        for bad in ["", "0123456789a", "0123456789abc", "0123456789g0"] {
            assert!(bad.parse::<Edition>().is_err(), "{bad}");
        }
    }

    #[test]
    fn an_app_starts_as_one_install_until_it_is_set_up() {
        let starting = Editions::new(digest(1)).at(Start::Starting(7));
        assert_eq!(starting.start(), Start::Starting(7));
        assert_ne!(starting, Editions::new(digest(1)).at(Start::Starting(8)));
        let mut encoded = Vec::new();
        starting.encode(&mut encoded);
        let decoded = Editions::decode(&mut Reader::new(&encoded));
        assert_eq!(decoded.as_ref(), Ok(&starting));
        assert_eq!(starting.at(Start::Running), of(1, &[], &[]));
        assert_eq!(of(1, &[], &[]).start(), Start::Running);
        encoded[0] = 2;
        assert!(Editions::decode(&mut Reader::new(&encoded)).is_err());
    }

    #[test]
    fn more_than_are_kept_and_one_twice_do_not_decode() {
        let read = |editions: &Editions| {
            let mut encoded = Vec::new();
            editions.encode(&mut encoded);
            Editions::decode(&mut Reader::new(&encoded)).ok()
        };
        let full = of(1, &[2, 3, 4], &[5, 6, 7]);
        assert_eq!(read(&full), Some(full));
        for bad in [
            of(1, &[2, 3, 4, 5], &[]),
            of(1, &[], &[2, 3, 4, 5]),
            of(1, &[1], &[]),
            of(1, &[2], &[2]),
            of(1, &[], &[1]),
        ] {
            assert_eq!(read(&bad), None, "{bad:?}");
        }
    }

    proptest! {
        //= docs/apps.md#try-a-version-and-go-back
        //# Of each app a space keeps the version that runs, the last three
        //# that ran before it, and the last three that were tried.
        #[test]
        fn whatever_is_asked_keeps_few_and_none_twice(
            asked in prop::collection::vec((0_u8..9, 0_u8..3), 0..24),
        ) {
            let mut editions = Editions::new(digest(0));
            for (version, how) in asked {
                let version = digest(version);
                match how {
                    0 => editions.take(version, Debut::Live),
                    1 => editions.take(version, Debut::Trial),
                    _ => {
                        let kept = editions.all().any(|kept| kept == version);
                        prop_assert_eq!(editions.switch(version), kept);
                    }
                }
                prop_assert!(how != 0 || editions.live() == version);
                let mut encoded = Vec::new();
                editions.encode(&mut encoded);
                let mut reader = Reader::new(&encoded);
                prop_assert_eq!(Editions::decode(&mut reader), Ok(editions.clone()));
                prop_assert!(reader.finish().is_ok());
            }
        }
    }
}
