//! The versions of an app a space keeps: the one it runs, one that some
//! people get before everybody does, those it ran before, and those it is only
//! tried with.
//!
//! A version kept beside the one that runs is shown at an address of its
//! own, where it reads the app's keys and writes none, and becomes the one
//! that runs by one command ([`Install::Switch`](super::Install::Switch)),
//! its body sent once. That goes back as well as forward.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Cohort, Person, Share};
use oleaph_data::Format;

use crate::command::app::AppName;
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
    /// It is the one the app runs from now on, also when it cannot write this
    /// format, which the app wrote until now: none of before runs again then.
    Leaving(Format),
}

/// The tag of [`Debut::Live`].
const LIVE: u8 = 0;
/// The tag of [`Debut::Trial`].
const TRIAL: u8 = 1;
/// The tag of [`Debut::Leaving`].
const LEAVING: u8 = 2;

impl Debut {
    /// Whether the app runs it from now on.
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Live | Self::Leaving(_))
    }

    /// Whether an app that wrote `format` until now may go on to a version that
    /// cannot write that.
    #[must_use]
    pub fn leaves(self, format: Format) -> bool {
        self == Self::Leaving(format)
    }

    /// Appends its tag, and the format that it leaves.
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Live => out.push(LIVE),
            Self::Trial => out.push(TRIAL),
            Self::Leaving(format) => {
                out.push(LEAVING);
                out.extend_from_slice(&format.get().to_le_bytes());
            }
        }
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
            LEAVING => Ok(Self::Leaving(Format::new(reader.read()?))),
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

/// What an app keeps a version for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    /// The app runs it.
    Live,
    /// Some people get it before everybody does.
    Candidate,
    /// The app ran it before.
    Before,
    /// It is only tried, or the app went back from it.
    Tried,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Live => "live",
            Self::Candidate => "candidate",
            Self::Before => "before",
            Self::Tried => "tried",
        })
    }
}

/// A version of an app on its way to everybody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    digest: Digest,
    cohort: Cohort,
}

impl Candidate {
    /// The version of `digest`, which `cohort` gets.
    #[must_use]
    pub const fn new(digest: Digest, cohort: Cohort) -> Self {
        Self { digest, cohort }
    }

    /// The version.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Who gets it.
    #[must_use]
    pub const fn cohort(&self) -> Cohort {
        self.cohort
    }
}

/// The versions of an app that is installed, by the digests of their
/// bodies.
///
/// It keeps [`Editions::BEFORE`] that it ran before the one it runs, the
/// last first, and [`Editions::TRIED`] others, the last to come first.
/// One it went back from is among the others: going back again goes on to
/// the one before, never to the one that was wrong.
///
/// Beside the one it runs, some people may get another, the
/// [`Candidate`], which the app then runs too. It is none of the others, so
/// that no number of versions to try pushes it out.
///
/// With them goes the format that whichever runs writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editions {
    start: Start,
    writing: Writing,
    live: Digest,
    candidate: Option<Candidate>,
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
            candidate: None,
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

    /// Whether a shard that keeps `kept` takes these: not once it took what a
    /// later record said, which a slow leader may not have read. Its data may
    /// be in the format of that.
    pub(crate) fn are_news(&self, kept: Option<&Self>) -> bool {
        kept.is_none_or(|kept| kept.writing.stamp() <= self.writing.stamp())
    }

    /// The version the app runs, for all but those who get the
    /// [`candidate`](Self::candidate).
    #[must_use]
    pub const fn live(&self) -> Digest {
        self.live
    }

    /// The version that some people get before everybody does, if there is
    /// one.
    #[must_use]
    pub const fn candidate(&self) -> Option<Candidate> {
        self.candidate
    }

    /// Those that the app's calls run: the one it runs, and the candidate.
    pub fn running(&self) -> impl Iterator<Item = Digest> + '_ {
        let candidate = self.candidate.as_ref().map(Candidate::digest);
        std::iter::once(self.live).chain(candidate)
    }

    /// What a call runs which names `edition`, if that is kept. One that
    /// names none runs what whoever `person` tells gets.
    pub fn release(
        &self,
        edition: Option<Edition>,
        person: impl FnOnce() -> Person,
    ) -> Option<Release> {
        let digest = if edition.is_some() {
            self.shown(edition)?
        } else {
            let candidate = self.candidate.filter(|had| had.cohort.holds(person()));
            candidate.map_or(self.live, |had| had.digest)
        };
        Some(self.releasing(digest))
    }

    /// Whether the app's calls run `release`.
    #[must_use]
    pub fn runs(&self, release: Release) -> bool {
        self.running().any(|run| self.releasing(run) == release)
    }

    /// The version of `digest` as the app's calls run it.
    #[must_use]
    pub const fn releasing(&self, digest: Digest) -> Release {
        Release::new(digest, self.writing.format())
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

    /// Every one with what it is kept for, the one it runs first.
    pub fn roles(&self) -> impl Iterator<Item = (Role, Digest)> + '_ {
        let candidate = self.candidate.as_ref().map(Candidate::digest);
        std::iter::once((Role::Live, self.live))
            .chain(candidate.map(|digest| (Role::Candidate, digest)))
            .chain(self.before.iter().map(|digest| (Role::Before, *digest)))
            .chain(self.tried.iter().map(|digest| (Role::Tried, *digest)))
    }

    /// Every one, the one it runs first.
    pub fn all(&self) -> impl Iterator<Item = Digest> + '_ {
        self.roles().map(|(_, digest)| digest)
    }

    /// The one `edition` names, if it is kept.
    fn named(&self, edition: Edition) -> Option<Digest> {
        self.all().find(|digest| Edition::of(*digest) == edition)
    }

    /// The one that `edition` names, or that it runs when that names none.
    #[must_use]
    pub fn shown(&self, edition: Option<Edition>) -> Option<Digest> {
        edition.map_or(Some(self.live), |edition| self.named(edition))
    }

    /// Takes in the version of `digest`, as `debut` says. One it keeps
    /// already as that says changes nothing, and so does a trial of one it
    /// ran before. A candidate is one no more once another runs.
    pub fn take(&mut self, digest: Digest, debut: Debut) {
        match debut {
            Debut::Live | Debut::Leaving(_) => self.run(digest),
            Debut::Trial if self.all().any(|kept| kept == digest) => {}
            Debut::Trial => self.try_first(digest),
        }
    }

    /// Keeps the version of `digest`, which it does not keep, as the last
    /// that came to be tried.
    fn try_first(&mut self, digest: Digest) {
        self.tried.insert(0, digest);
        self.tried.truncate(Self::TRIED);
    }

    /// Gives `candidate` to some people from now on, whether or not it was
    /// kept, and stops another that some got: whether it is not the version
    /// the app runs already.
    pub fn begin(&mut self, candidate: Candidate) -> bool {
        if candidate.digest() == self.live {
            return false;
        }
        self.drop_kept(candidate.digest());
        let _stopped = self.stop();
        self.candidate = Some(candidate);
        self.writing = self.writing.stamped();
        true
    }

    /// Gives the candidate to `share` of the people from now on, or to
    /// everybody when that is what it is: whether there is one, and fewer got
    /// it.
    pub fn widen(&mut self, share: Share) -> bool {
        let Some(candidate) = self.candidate.filter(|had| had.cohort.share() < share) else {
            return false;
        };
        if share == Share::EVERYBODY {
            self.run(candidate.digest());
        } else {
            self.candidate = Some(Candidate::new(
                candidate.digest,
                candidate.cohort.widened(share),
            ));
            self.writing = self.writing.stamped();
        }
        true
    }

    /// Gives the candidate to nobody any more, and keeps it among those
    /// tried: whether there was one.
    pub fn stop(&mut self) -> bool {
        let Some(candidate) = self.candidate.take() else {
            return false;
        };
        self.try_first(candidate.digest());
        self.writing = self.writing.stamped();
        true
    }

    /// Runs the version of `digest` from now on: whether it is kept. It
    /// goes back to one it ran before, and the one it ran, and those it ran
    /// after that one, are among those tried from then on.
    pub fn switch(&mut self, digest: Digest) -> bool {
        if !self.all().any(|kept| kept == digest) {
            return false;
        }
        if let Some(back) = self.before.iter().position(|kept| *kept == digest) {
            let _stopped = self.stop();
            let mut tried = vec![std::mem::replace(&mut self.live, digest)];
            tried.extend(self.before.drain(..=back).take(back));
            tried.append(&mut self.tried);
            self.tried = tried;
            self.tried.truncate(Self::TRIED);
            self.writing = self.writing.stamped();
            return true;
        }
        self.run(digest);
        true
    }

    /// Runs the version of `digest` for everybody, and keeps the one it ran
    /// as the last before it.
    fn run(&mut self, digest: Digest) {
        self.drop_kept(digest);
        let _stopped = self.stop();
        if self.live == digest {
            return;
        }
        self.writing = self.writing.stamped();
        let left = std::mem::replace(&mut self.live, digest);
        self.before.insert(0, left);
        self.before.truncate(Self::BEFORE);
    }

    /// Has the version of `digest` be none of those kept beside the one it
    /// runs.
    fn drop_kept(&mut self, digest: Digest) {
        self.candidate = self.candidate.filter(|had| had.digest() != digest);
        for kept in [&mut self.before, &mut self.tried] {
            kept.retain(|other| *other != digest);
        }
    }

    /// Appends `0`, or `1 | number u64` of an app that is starting, what
    /// [`Writing::encode`] writes, and `digest | count u8 | digest* |
    /// count u8 | digest*`: the one it runs, those before and those tried.
    /// Last comes `0`, or `1` and the candidate's digest and [`Cohort`].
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
        match &self.candidate {
            None => out.push(ALONE),
            Some(candidate) => {
                out.push(WIDENING);
                candidate.digest.encode(out);
                candidate.cohort.encode(out);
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
        match reader.read::<u8>()? {
            ALONE => {}
            WIDENING => {
                let digest = editions.another(reader)?;
                editions.candidate = Some(Candidate::new(digest, Cohort::decode(reader)?));
            }
            other => return Err(DecodeError::Tag(other)),
        }
        Ok(editions)
    }

    /// Reads the digest of one it does not hold yet.
    fn another(&self, reader: &mut Reader<'_>) -> Result<Digest, DecodeError> {
        let digest = Digest::decode(reader)?;
        self.is_new(digest)?;
        Ok(digest)
    }

    /// Checks that it does not hold the version of `digest` yet.
    fn is_new(&self, digest: Digest) -> Result<(), DecodeError> {
        if self.all().any(|kept| kept == digest) {
            return Err(DecodeError::Invalid);
        }
        Ok(())
    }
}

/// The tag of an app that everybody gets the same version of.
const ALONE: u8 = 0;
/// The tag of one with a candidate.
const WIDENING: u8 = 1;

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
    use std::cell::Cell;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{
        Candidate, Cohort, Debut, Edition, Editions, Person, Share, Shown, Start, Writing,
    };
    use crate::command::body::{Digest, Release};

    fn digest(byte: u8) -> Digest {
        Digest::component(&[byte])
    }

    fn of(live: u8, before: &[u8], tried: &[u8]) -> Editions {
        Editions {
            start: Start::Running,
            live: digest(live),
            candidate: None,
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
    fn each_is_told_with_what_it_is_kept_for() {
        let mut editions = installed(&[1, 2, 3]);
        editions.take(digest(4), Debut::Trial);
        assert!(editions.begin(Candidate::new(digest(5), Cohort::new(1, Share::NOBODY))));
        let told: Vec<_> = editions
            .roles()
            .map(|(role, digest)| (role.to_string(), digest))
            .collect();
        let roles = [
            ("live", 3),
            ("candidate", 5),
            ("before", 2),
            ("before", 1),
            ("tried", 4),
        ];
        assert_eq!(told, roles.map(|(role, of)| (role.to_owned(), digest(of))));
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

    fn candidate(version: u8, turn: u64, share: &str) -> Candidate {
        Candidate::new(digest(version), Cohort::new(turn, share.parse().unwrap()))
    }

    fn widening(editions: Editions, candidate: Candidate) -> Editions {
        Editions {
            candidate: Some(candidate),
            ..editions
        }
    }

    #[test]
    fn some_get_a_candidate_until_everybody_does() {
        let mut editions = of(2, &[1], &[3, 4, 5]);
        assert!(!editions.widen(Share::EVERYBODY), "there is none");
        assert!(!editions.stop());
        let first = candidate(3, 9, "5%");
        assert!(editions.begin(first));
        assert_eq!(versions(&editions), widening(of(2, &[1], &[4, 5]), first));
        assert!(editions.running().eq([digest(2), digest(3)]));
        assert_eq!(editions.named(Edition::of(digest(3))), Some(digest(3)));
        assert_eq!(editions.live(), digest(2));
        assert!(!editions.widen("5%".parse().unwrap()), "as many as do");
        assert!(!editions.widen("1%".parse().unwrap()), "fewer than do");
        assert!(editions.widen("50%".parse().unwrap()));
        assert_eq!(editions.candidate(), Some(candidate(3, 9, "50%")));
        assert!(editions.widen(Share::EVERYBODY));
        assert_eq!(versions(&editions), of(3, &[2, 1], &[4, 5]));
        assert!(editions.running().eq([digest(3)]));
    }

    #[test]
    fn one_that_is_stopped_is_kept_to_be_tried() {
        let mut editions = of(2, &[1], &[4, 5, 6]);
        assert!(!editions.begin(candidate(2, 1, "5%")), "it runs already");
        assert_eq!(editions.candidate(), None);
        assert!(editions.begin(candidate(3, 1, "5%")));
        assert!(editions.stop());
        assert_eq!(versions(&editions), of(2, &[1], &[3, 4, 5]));
        assert!(editions.begin(candidate(4, 2, "5%")));
        let next = candidate(7, 3, "5%");
        assert!(editions.begin(next), "in its place");
        assert_eq!(versions(&editions), widening(of(2, &[1], &[4, 3, 5]), next));
        let again = candidate(7, 4, "1%");
        assert!(editions.begin(again), "with other people");
        assert_eq!(
            versions(&editions),
            widening(of(2, &[1], &[4, 3, 5]), again)
        );
    }

    #[test]
    fn a_trial_leaves_a_candidate_and_another_to_run_ends_it() {
        let with = |live| widening(live, candidate(7, 1, "5%"));
        let mut tried = with(of(2, &[1], &[3, 4, 5]));
        tried.take(digest(7), Debut::Trial);
        assert_eq!(versions(&tried), with(of(2, &[1], &[3, 4, 5])));
        tried.take(digest(6), Debut::Trial);
        assert_eq!(versions(&tried), with(of(2, &[1], &[6, 3, 4])));

        let mut newer = with(of(2, &[1], &[]));
        newer.take(digest(3), Debut::Live);
        assert_eq!(versions(&newer), of(3, &[2, 1], &[7]));
        let mut back = with(of(2, &[1], &[]));
        assert!(!back.switch(digest(9)), "it is not kept");
        assert_eq!(versions(&back), with(of(2, &[1], &[])));
        assert!(back.switch(digest(1)));
        assert_eq!(versions(&back), of(1, &[], &[2, 7]));
        let mut same = with(of(2, &[1], &[]));
        assert!(same.switch(digest(2)));
        assert_eq!(versions(&same), of(2, &[1], &[7]));
        let mut through = with(of(2, &[1], &[3, 4, 5]));
        assert!(through.switch(digest(7)));
        assert_eq!(versions(&through), of(7, &[2, 1], &[3, 4, 5]));
    }

    #[test]
    fn a_person_is_given_one_of_those_running() {
        let person = Person::named(b"someone");
        let alone = of(1, &[], &[]);
        let asked = Cell::new(0);
        let telling = || {
            asked.set(asked.get() + 1);
            person
        };
        assert_eq!(
            alone.release(None, telling).map(Release::digest),
            Some(digest(1))
        );
        assert_eq!(asked.get(), 0, "there is nothing to choose");
        let of_all = |share| widening(of(1, &[], &[]), candidate(2, 1, share));
        assert_eq!(
            of_all("100%").release(None, || person).map(Release::digest),
            Some(digest(2))
        );
        assert_eq!(
            of_all("0%").release(None, || person).map(Release::digest),
            Some(digest(1))
        );
        assert_eq!(
            of_all("100%")
                .release(Some(Edition::of(digest(1))), || person)
                .map(Release::digest),
            Some(digest(1)),
            "it names one"
        );
    }

    #[test]
    fn a_candidate_that_is_another_too_does_not_decode() {
        let encoded = |editions: &Editions| {
            let mut encoded = Vec::new();
            editions.encode(&mut encoded);
            encoded
        };
        let read = |bytes: &[u8]| Editions::decode(&mut Reader::new(bytes)).ok();
        let good = widening(of(1, &[2], &[3]), candidate(4, 1, "5%"));
        assert_eq!(read(&encoded(&good)), Some(good.clone()));
        for version in [1, 2, 3] {
            let twice = widening(of(1, &[2], &[3]), candidate(version, 1, "5%"));
            assert_eq!(read(&encoded(&twice)), None);
        }
        let mut more_than_all = encoded(&good);
        let share = more_than_all.len() - 2;
        more_than_all[share..].copy_from_slice(&10_001_u16.to_le_bytes());
        assert_eq!(read(&more_than_all), None);
        let mut neither = encoded(&of(1, &[], &[]));
        *neither.last_mut().unwrap() = 2;
        assert_eq!(read(&neither), None);
    }

    proptest! {
        //= docs/apps.md#try-a-version-and-go-back
        //# Of each app a space keeps the version that runs, the last three
        //# that ran before it, and the last three that were tried.
        #[test]
        fn whatever_is_asked_keeps_few_and_none_twice(
            asked in prop::collection::vec((0_u8..9, 0_u8..6), 0..24),
        ) {
            let mut editions = Editions::new(digest(0));
            for (version, how) in asked {
                let version = digest(version);
                match how {
                    0 => editions.take(version, Debut::Live),
                    1 => editions.take(version, Debut::Trial),
                    2 => {
                        let live = editions.live();
                        let begun = editions.begin(Candidate::new(version, Cohort::new(1, Share::NOBODY)));
                        prop_assert_eq!(begun, version != live);
                        prop_assert_eq!(editions.live(), live);
                    }
                    3 => {
                        let candidate = editions.candidate().map(|had| had.digest());
                        prop_assert_eq!(editions.widen(Share::EVERYBODY), candidate.is_some());
                        prop_assert!(candidate.is_none_or(|had| editions.live() == had));
                    }
                    4 => {
                        let had = editions.candidate().is_some();
                        prop_assert_eq!(editions.stop(), had);
                        prop_assert_eq!(editions.candidate(), None);
                    }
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
