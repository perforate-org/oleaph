//! Who may put versions of the apps of a shard without a controller's key, and
//! how often the live version of each changed.
//!
//! A space that shares its shard keeps its own among its keys, as a
//! [`Roster`], so that it goes where they go. The keys of the CI services
//! are not a space's to say: every member of the shard looks at the list of
//! each. So the publishers of such a space are the jobs of a
//! [`Common`] service, or machines with keys of their own, and none has the
//! members ask a server of its choice.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Callers;
use oleaph_jobs::{Issuer, Publisher, PublisherId, Reach, Service};
use oleaph_storage::{
    AppName, BucketName, Digest, FieldedState, Install, Installed, Prefix, WriteBatch,
};

use super::Disallowed;
use crate::rejection::{Faulty as _, Undone};
use crate::wire::{put_count, read_ordered};

/// How many publishers the apps of a shard may have.
const MOST: usize = 256;

/// How many those of a space that shares its shard may: all of them are read
/// for each step that one takes.
const MOST_OF_SPACE: usize = 16;

/// Who may put versions of an app of a shard without a controller's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    app: AppName,
    bucket: Option<BucketName>,
    publisher: Publisher,
}

impl Enrolled {
    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The bucket that the files of its versions go to, if they may have any.
    #[must_use]
    pub const fn bucket(&self) -> Option<&BucketName> {
        self.bucket.as_ref()
    }

    /// Who puts them.
    #[must_use]
    pub const fn publisher(&self) -> &Publisher {
        &self.publisher
    }

    /// Writes `app | bucket | publisher`, each length prefixed.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.app.as_str().as_bytes())?;
        let bucket = self.bucket.as_ref();
        put_bytes(out, bucket.map_or(&[][..], BucketName::as_bytes))?;
        put_bytes(out, self.publisher.to_string().as_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            app: app(reader)?,
            bucket: match text(reader)? {
                "" => None,
                name => Some(name.parse().map_err(|_| DecodeError::Invalid)?),
            },
            publisher: text(reader)?.parse().map_err(|_| DecodeError::Invalid)?,
        })
    }
}

/// Reads a length-prefixed text off the front of `reader`.
fn text<'r>(reader: &mut Reader<'r>) -> Result<&'r str, DecodeError> {
    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

/// Reads the name of an app, length prefixed.
pub(super) fn app(reader: &mut Reader<'_>) -> Result<AppName, DecodeError> {
    text(reader)?.parse().map_err(|_| DecodeError::Invalid)
}

/// The publishers of some apps, by number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publishers(BTreeMap<PublisherId, Enrolled>);

impl Publishers {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Each, in the order of their numbers.
    pub fn iter(&self) -> impl Iterator<Item = (PublisherId, &Enrolled)> {
        self.0.iter().map(|(id, enrolled)| (*id, enrolled))
    }

    /// The one called `id`.
    pub(crate) fn called(&self, id: PublisherId) -> Result<&Enrolled, Disallowed> {
        let enrolled = self.0.get(&id);
        enrolled.ok_or_else(|| Disallowed::new("no such publisher"))
    }

    /// Takes over those of `other` whose numbers are nobody's here.
    pub(super) fn join(&mut self, other: &Self) {
        for (id, enrolled) in &other.0 {
            let kept = self.0.entry(*id);
            let _kept = kept.or_insert_with(|| enrolled.clone());
        }
    }

    /// Keeps those of the apps that `stays` says stay.
    pub(super) fn keep_of(&mut self, stays: impl Fn(&AppName) -> bool) {
        self.0.retain(|_, enrolled| stays(&enrolled.app));
    }

    /// The services whose jobs some are, one as often as it has some.
    pub(super) fn issuers(&self) -> impl Iterator<Item = &Issuer> {
        let publishers = self.0.values();
        publishers.filter_map(|enrolled| enrolled.publisher.issuer())
    }

    /// What `install` asks of those of a shard whose callers may be `callers`,
    /// if that is to take one in or to drop one: that it changed them so.
    ///
    /// # Errors
    ///
    /// Why it is not taken. Nothing changed then.
    pub(super) fn read(
        &mut self,
        install: &Install,
        callers: Callers,
    ) -> Result<Option<()>, Disallowed> {
        match install {
            Install::Enrolment {
                app,
                publisher,
                bucket,
                line,
            } => {
                let enrolled = Enrolled {
                    app: app.clone(),
                    bucket: bucket.clone(),
                    publisher: line.parse().map_err(Disallowed::new)?,
                };
                self.enrol(PublisherId::new(*publisher), enrolled, callers)
                    .map(Some)
            }
            Install::Dismissal(publisher) => {
                let was = self.0.remove(&PublisherId::new(*publisher));
                let was = was.ok_or_else(|| Disallowed::new("no such publisher"));
                was.map(|_was| Some(()))
            }
            Install::App { .. } | _ => Ok(None),
        }
    }

    /// Takes in the publisher `id`, which `enrolled` tells of.
    fn enrol(
        &mut self,
        id: PublisherId,
        enrolled: Enrolled,
        callers: Callers,
    ) -> Result<(), Disallowed> {
        let publisher = &enrolled.publisher;
        let asked = (publisher.reach(), publisher.issuer(), callers);
        if let (Reach::Live, Some(_), Callers::PostQuantum) = asked {
            return Err(Disallowed::new(
                "a quantum computer breaks the signatures of CI services: their jobs may put \
                 candidates here, and a controller makes them live",
            ));
        }
        if self.0.contains_key(&id) {
            return Err(Disallowed::new("the number is another publisher's"));
        }
        if self.0.len() >= MOST {
            return Err(Disallowed::new(format_args!(
                "the apps of a shard have {MOST} publishers at most"
            )));
        }
        let _none = self.0.insert(id, enrolled);
        Ok(())
    }

    /// Writes `count u32 | (id [u8; 16] | enrolled)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|(id, enrolled)| {
            out.extend_from_slice(id.as_bytes());
            enrolled.encode(out)
        })
    }

    /// Reads what [`Publishers::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        read_ordered(reader, |reader| {
            Ok((PublisherId::new(reader.read()?), Enrolled::decode(reader)?))
        })
        .map(Self)
    }
}

/// The live version of each of some apps, and how often it changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Standings(BTreeMap<AppName, Standing>);

/// That of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Standing {
    live: Digest,
    turn: u64,
}

impl Standings {
    /// Of none.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Whether `app` has a live version.
    pub(super) fn has(&self, app: &AppName) -> bool {
        self.0.contains_key(app)
    }

    /// The live version of `app`.
    pub(super) fn live(&self, app: &AppName) -> Option<Digest> {
        self.0.get(app).map(|standing| standing.live)
    }

    /// How often it has changed.
    pub(super) fn turn(&self, app: &AppName) -> u64 {
        self.0.get(app).map_or(0, |standing| standing.turn)
    }

    /// Whether the live version of `app` changed `turn` times and no more.
    pub(super) fn is_turn(&self, app: &AppName, turn: u64) -> Result<(), Disallowed> {
        let now = self.turn(app);
        if now == turn {
            return Ok(());
        }
        Err(changed(app, now, turn))
    }

    /// Goes by `lives`, the live version of each app there is now, one change
    /// after what it was, or after as many as `told` tells. Those there were.
    pub(super) fn follow<'a>(
        &mut self,
        lives: impl Iterator<Item = (&'a AppName, Digest)>,
        told: impl Fn(&AppName, Digest) -> Option<u64>,
    ) -> Self {
        let now = lives.map(|(app, live)| {
            let counted = match self.0.get(app) {
                Some(standing) if standing.live == live => standing.turn,
                Some(standing) => standing.turn.saturating_add(1),
                None => 1,
            };
            let turn = told(app, live).unwrap_or(counted);
            (app.clone(), Standing { live, turn })
        });
        let now = Self(now.collect());
        std::mem::replace(self, now)
    }

    /// Writes `count u32 | (app | live | turn u64)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (app, standing) in &self.0 {
            put_bytes(out, app.as_str().as_bytes())?;
            standing.live.encode(out);
            out.extend_from_slice(&standing.turn.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Standings::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        read_ordered(reader, |reader| {
            let app = app(reader)?;
            let live = Digest::decode(reader)?;
            let turn = reader.read()?;
            Ok((app, Standing { live, turn }))
        })
        .map(Self)
    }
}

/// Why nothing comes of what is for after `turn` changes of the live version
/// of `app`, which has changed `now` times.
pub(super) fn changed(app: &AppName, now: u64, turn: u64) -> Disallowed {
    Disallowed::new(format_args!(
        "the live version of {app} has changed {now} times, and this is for after {turn}"
    ))
}

/// A CI service whose jobs may publish the apps of a space that shares its
/// shard: all the world's, on a server that nobody who opens a space chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Common {
    GitHub,
    GitLab,
}

impl Common {
    /// Each.
    pub(super) const ALL: [Self; 2] = [Self::GitHub, Self::GitLab];

    const GITLAB: &'static str = "https://gitlab.com";

    /// What stands for it in a key.
    pub(super) const fn tag(self) -> u8 {
        match self {
            Self::GitHub => 1,
            Self::GitLab => 2,
        }
    }

    /// It, as the members ask it for its keys.
    pub(super) fn issuer(self) -> Option<Issuer> {
        match self {
            Self::GitHub => Some(Issuer::github()),
            Self::GitLab => Issuer::new(Self::GITLAB, Service::GitLab).ok(),
        }
    }

    /// The one that `issuer` is.
    fn of(issuer: &Issuer) -> Option<Self> {
        let is_it = |common: &Self| common.issuer().as_ref() == Some(issuer);
        Self::ALL.into_iter().find(is_it)
    }
}

/// Who may put versions of the apps of a space that shares its shard, and how
/// often the live version of each app that one publishes changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roster {
    publishers: Publishers,
    standings: Standings,
}

impl Roster {
    /// That of the space of `area`, as `kv` has it.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or what it holds does not read.
    pub(crate) fn of(kv: &FieldedState, area: &Prefix) -> Result<Self, Undone<Disallowed>> {
        let Some(held) = kv.get(&Installed::publishers(area)).faulty()? else {
            return Ok(Self::default());
        };
        let mut reader = Reader::new(&held);
        let read = Self::decode(&mut reader).and_then(|read| reader.finish().map(|()| read));
        Ok(read.map_err(|_| Disallowed::new("the publishers of the space are garbled"))?)
    }

    /// The publishers.
    #[must_use]
    pub const fn publishers(&self) -> &Publishers {
        &self.publishers
    }

    /// How often the live version of `app` has changed since it has a
    /// publisher, and its first counts.
    #[must_use]
    pub fn turn(&self, app: &AppName) -> u64 {
        self.standings.turn(app)
    }

    /// Whether the live version of `app` changed `turn` times and no more.
    pub(super) fn is_turn(&self, app: &AppName, turn: u64) -> Result<(), Disallowed> {
        self.standings.is_turn(app, turn)
    }

    /// The services whose jobs some publishers are.
    pub(super) fn services(&self) -> impl Iterator<Item = Common> {
        self.publishers.issuers().filter_map(Common::of)
    }

    /// What writes down that a space, whose roster in `kv` this is, has the
    /// publishers that `install` takes in or drops, if it does: on a shard whose
    /// callers may be `callers`.
    ///
    /// # Errors
    ///
    /// Why it is not taken, or `kv` cannot be read.
    pub(super) fn enrolling(
        kv: &FieldedState,
        (area, install): (&Prefix, &Install),
        callers: Callers,
    ) -> Result<Option<WriteBatch>, Undone<Disallowed>> {
        if !matches!(install, Install::Enrolment { .. } | Install::Dismissal(_)) {
            return Ok(None);
        }
        let mut roster = Self::of(kv, area)?;
        if roster.publishers.read(install, callers)?.is_none() {
            return Ok(None);
        }
        roster.fits()?;
        Ok(Some(roster.keeping(area)?))
    }

    /// Whether a shard that others share takes it.
    fn fits(&self) -> Result<(), Disallowed> {
        let all = &self.publishers.0;
        let mut each = all.values();
        each.try_for_each(|one| Self::admits(all.len(), (&one.publisher, one.bucket.as_ref())))
    }

    /// Whether a space that shares its shard may have `publisher`, whose
    /// versions have files in `bucket` if there is one, as one of `count`.
    ///
    /// # Errors
    ///
    /// Why it may not.
    pub fn admits(
        count: usize,
        (publisher, bucket): (&Publisher, Option<&BucketName>),
    ) -> Result<(), Disallowed> {
        if count > MOST_OF_SPACE {
            return Err(Disallowed::new(format_args!(
                "the apps of a space that shares its shard have {MOST_OF_SPACE} publishers at most"
            )));
        }
        if publisher
            .issuer()
            .is_some_and(|issuer| Common::of(issuer).is_none())
        {
            return Err(Disallowed::new(
                "on a shard that spaces share, jobs of GitHub Actions of github.com and GitLab CI \
                 of gitlab.com publish apps, and machines with keys of their own",
            ));
        }
        if publisher.reach() == Reach::PullRequests {
            return Err(Disallowed::new(
                "on a shard that spaces share, no app runs for a pull request",
            ));
        }
        if bucket.is_some() {
            return Err(Disallowed::new(
                "a publisher puts no files in a bucket of a space that shares its shard",
            ));
        }
        Ok(())
    }

    /// What writes down what became of it now that the apps of `area` are as
    /// `kv` has them: nothing if it is the same.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or what it holds does not read.
    pub(super) fn following(
        kv: &FieldedState,
        area: &Prefix,
        installed: &Installed,
    ) -> Result<Option<WriteBatch>, Undone<Disallowed>> {
        let before = Self::of(kv, area)?;
        let mut roster = before.clone();
        let named: Vec<&AppName> = before.publishers.0.values().map(Enrolled::app).collect();
        let lives = installed.apps().map(|(app, kept)| (app, kept.live()));
        let lives = lives.filter(|(app, _)| named.contains(app));
        let was = roster.standings.follow(lives, |_, _| None);
        let Self {
            publishers,
            standings,
        } = &mut roster;
        // A publisher may be registered before its app's first version.
        publishers.keep_of(|app| !was.has(app) || standings.has(app));
        if roster == before {
            return Ok(None);
        }
        Ok(Some(roster.keeping(area)?))
    }

    /// What has the space of `area` keep it.
    fn keeping(&self, area: &Prefix) -> Result<WriteBatch, Disallowed> {
        let key = Installed::publishers(area);
        if *self == Self::default() {
            return Ok(WriteBatch::new().delete(key));
        }
        let mut out = Vec::new();
        self.publishers.encode(&mut out).map_err(Disallowed::new)?;
        self.standings.encode(&mut out).map_err(Disallowed::new)?;
        Ok(WriteBatch::new().put(key, out))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            publishers: Publishers::decode(reader)?,
            standings: Standings::decode(reader)?,
        })
    }
}
