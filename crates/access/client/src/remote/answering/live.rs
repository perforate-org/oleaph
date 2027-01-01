//! Reads whose answers a node keeps up to date, as
//! [`Call::Live`](crate::remote::Call::Live) asks for them.
//!
//! ```text
//! asked   = u128(holder) (1 u64(number) read | 2 heed)
//! read    = 1 as-of | 2 u64(moment) chance bytes(command)
//! heed    = u64(reign) u64(heard) (1 u64(past) | 2 u64(past)) u64(within, ms)
//!           count u32 u64(number)*
//! told    = u64(reign) (1 kept findings | 2 heard)
//! kept    = (1 watching | 2 changed | 3 full) (0 | 1 u64(until))
//! findings = 1 count u32 sight* | 2 outcome
//! heard   = u64(heard) u64(quiet) (1 u64(version) | 2 u64(moment))
//!           count u32 (u64(number) u64(moment))*
//! ```
//!
//! The leader watches what a read looked at, and tells of the first change of
//! it to the node that reads: [`oleaph_watches`].

use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
#[cfg(feature = "bft")]
use oleaph_storage::Prefix;
use oleaph_storage::{
    Access, Chance, Command, Deadline, KvStateOn, Outcome, Searched, Unsettled, Version,
};
use oleaph_watches::{
    Heard, Holder, Number, Placed, Recorded, Recorder, Reign, Seen, Watches, Word, Words,
};

use super::beside::Beside;
use super::{as_of, query};
use crate::remote::as_of::{put_sights, read_sights};
use crate::remote::{
    AS_OF, ASKED, AsOf, LIVE, NONE, Reply, SOME, Sight, TOLD, failed, millis, put_count,
};

const READ: u8 = 1;
const HEED: u8 = 2;

const LOOKS: u8 = 1;
const APP: u8 = 2;

const PAST: u8 = 1;
const APPLIED: u8 = 2;

const THROUGH: u8 = 1;
const OPEN: u8 = 2;

const WATCHING: u8 = 1;
const CHANGED: u8 = 2;
const FULL: u8 = 3;

/// How many watches one [`Heed`] gives up at most.
pub const MOST_LEFT: usize = 1 << 16;

/// What a node that keeps answers up to date asks the leader of a shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    holder: Holder,
    asked: Asked,
}

/// What of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Read(Number, Read),
    Heed(Heed),
}

/// What the area of a shard rests on whose app is asked: `holds` says of what
/// `key` holds whether the area is there, or why not.
#[derive(Debug)]
pub(crate) struct Ground {
    key: Vec<u8>,
    holds: fn(Option<&[u8]>) -> Result<(), Reply>,
}

impl Ground {
    #[cfg(feature = "bft")]
    pub(crate) const fn new(key: Vec<u8>, holds: fn(Option<&[u8]>) -> Result<(), Reply>) -> Self {
        Self { key, holds }
    }
}

/// A read as of a moment, whose answer is to be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Read {
    /// Of keys and of the graph.
    Looks(AsOf),
    /// By an app, which only reads: as of when, and what its random values are
    /// made of, which whoever asks it chose.
    App((Deadline, Chance), Box<oleaph_storage::Call>),
}

impl Read {
    /// By `call` of an app, as of `moment` and drawing of `chance`; `None` when it is of none, or may
    /// write, or runs once.
    #[must_use]
    pub fn app((moment, chance): (Deadline, Chance), call: oleaph_storage::Call) -> Option<Self> {
        let reads = call.access() == Access::Read
            && call.app_name().is_some()
            && call.body().is_none()
            && call.cause().is_none();
        reads.then(|| Self::App((moment, chance), Box::new(call)))
    }

    /// As of when it reads.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        match self {
            Self::Looks(asked) => asked.moment(),
            Self::App((moment, _), _) => *moment,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Looks(asked) => {
                out.push(LOOKS);
                asked.encode(out)
            }
            Self::App((moment, chance), call) => {
                out.push(APP);
                put_moment(out, *moment);
                chance.encode(out);
                let command = Command::Call((**call).clone());
                let encoded = command.encode().map_err(io::Error::other)?;
                put_bytes(out, encoded.payload())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LOOKS => match reader.read::<u8>()? {
                AS_OF => Ok(Self::Looks(AsOf::decode(reader)?)),
                other => Err(DecodeError::Tag(other)),
            },
            APP => {
                let moment = Deadline::from_nanos(reader.read()?);
                let chance = Chance::decode(reader)?;
                let Command::Call(call) = Command::decode(ASKED, reader.bytes()?)? else {
                    return Err(DecodeError::Invalid);
                };
                Self::app((moment, chance), call).ok_or(DecodeError::Invalid)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Up to where a [`Heed`] asks for every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Until {
    /// Up to this moment: nothing commits at it any more once that is told.
    Moment(Deadline),
    /// All that applied where it is asked, as it is asked: on a leader, all
    /// that was answered by then, but for what a transaction does of whose end
    /// it did not hear. Those that began by this moment, or by the time there
    /// if that is not given, are told of ([`Applied::Open`]).
    Applied(Option<Deadline>),
}

impl Until {
    fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Moment(past) => {
                out.push(PAST);
                put_moment(out, past);
            }
            Self::Applied(past) => {
                out.push(APPLIED);
                put_moment(out, past.unwrap_or(Deadline::ZERO));
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            PAST => Ok(Self::Moment(Deadline::from_nanos(reader.read()?))),
            APPLIED => {
                let past = Deadline::from_nanos(reader.read()?);
                Ok(Self::Applied(
                    Some(past).filter(|past| *past != Deadline::ZERO),
                ))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A question for what changed of what is watched.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Heed {
    /// Whose words it heard last, and how many of them.
    pub heard: (Reign, Heard),
    /// Of which changes, at least, it wants to know.
    pub until: Until,
    /// How long it waits for a change, if there is none yet.
    pub within: Duration,
    /// What the leader need not watch any longer, at most [`MOST_LEFT`].
    pub left: Vec<Number>,
}

impl Heed {
    /// Of every change up to `past` that is not `heard`: at once.
    #[must_use]
    pub const fn new(heard: (Reign, Heard), past: Deadline) -> Self {
        Self::of(heard, Until::Moment(past))
    }

    /// Of every change that applied and is not `heard`: at once. Whether
    /// transactions that began by `past` ended is told too.
    #[must_use]
    pub const fn applied(heard: (Reign, Heard), past: Option<Deadline>) -> Self {
        Self::of(heard, Until::Applied(past))
    }

    const fn of(heard: (Reign, Heard), until: Until) -> Self {
        Self {
            heard,
            until,
            within: Duration::ZERO,
            left: Vec::new(),
        }
    }

    /// The same, once there is a change, or `within` passed.
    #[must_use]
    pub fn waiting(self, within: Duration) -> Self {
        Self { within, ..self }
    }

    /// The same, which gives the watches `left` up.
    #[must_use]
    pub fn leaving(self, left: Vec<Number>) -> Self {
        Self { left, ..self }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (reign, heard) = self.heard;
        put_u64(out, reign.get());
        put_u64(out, heard.get());
        self.until.encode(out);
        put_u64(out, millis(self.within));
        put_count(out, self.left.len())?;
        self.left
            .iter()
            .for_each(|number| put_u64(out, number.get()));
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let heard = (Reign::new(reader.read()?), Heard::new(reader.read()?));
        let until = Until::decode(reader)?;
        let within = Duration::from_millis(reader.read()?);
        let count = reader.read::<u32>()?;
        if usize::try_from(count).map_or(true, |count| count > MOST_LEFT) {
            return Err(DecodeError::Invalid);
        }
        let left = (0..count).map(|_| Ok(Number::new(reader.read()?)));
        let left = left.collect::<Result<_, DecodeError>>()?;
        Ok(Self::of(heard, until).waiting(within).leaving(left))
    }
}

impl Live {
    /// `read`, by `holder`, who numbers the watch of what it looks at
    /// `number`.
    #[must_use]
    pub const fn read(holder: Holder, number: Number, read: Read) -> Self {
        let asked = Asked::Read(number, read);
        Self { holder, asked }
    }

    /// `heed`, by `holder`.
    #[must_use]
    pub const fn heed(holder: Holder, heed: Heed) -> Self {
        let asked = Asked::Heed(heed);
        Self { holder, asked }
    }

    /// How long whoever asks waits for a change: `None` when it reads.
    #[must_use]
    pub const fn within(&self) -> Option<Duration> {
        match &self.asked {
            Asked::Heed(heed) => Some(heed.within),
            Asked::Read(..) => None,
        }
    }

    /// Waits until the leader's `replica` has something to tell whoever asks,
    /// if it asks for changes. Its answer is to be read after that.
    pub async fn stirred(&self, replica: &impl Replicated) {
        let (Asked::Heed(heed), Some(watches)) = (&self.asked, replica.watches()) else {
            return;
        };
        watches.leave(self.holder, &heed.left);
        loop {
            let now = replica.moment();
            let bell = watches.bell(self.holder, now);
            let words = watches.words(self.holder, heed.heard, now);
            if words.reign != heed.heard.0 || !words.words.is_empty() {
                return;
            }
            bell.notified().await;
        }
    }

    /// Whether the node asked runs an app to answer it.
    pub(crate) const fn runs_an_app(&self) -> bool {
        matches!(self.asked, Asked::Read(_, Read::App(..)))
    }

    /// Checks with `vouch` that whoever the call of an app names as its caller
    /// made it: whoever hands a member a read may name any.
    ///
    /// # Errors
    ///
    /// As `vouch` says, or `None` when nothing proves who made it.
    #[cfg(feature = "bft")]
    pub(crate) fn vouched<E>(
        &self,
        vouch: impl FnOnce(&oleaph_storage::Call) -> Result<(), E>,
    ) -> Result<(), Option<E>> {
        let Asked::Read(_, Read::App(_, call)) = &self.asked else {
            return Ok(());
        };
        if !query::is_told(call) {
            return Err(None);
        }
        call.proof().map_or(Ok(()), |_| vouch(call)).map_err(Some)
    }

    /// The call of an app that it makes, if that is what it reads.
    #[cfg(feature = "bft")]
    pub(crate) const fn call(&self) -> Option<&oleaph_storage::Call> {
        if let Asked::Read(_, Read::App(_, call)) = &self.asked {
            Some(call)
        } else {
            None
        }
    }

    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(LIVE);
        out.extend_from_slice(&self.holder.get().to_le_bytes());
        match &self.asked {
            Asked::Read(number, read) => {
                out.push(READ);
                put_u64(out, number.get());
                read.encode(out)
            }
            Asked::Heed(heed) => {
                out.push(HEED);
                heed.encode(out)
            }
        }
    }

    /// Reads what [`Self::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let holder = Holder::new(reader.read()?);
        match reader.read::<u8>()? {
            READ => {
                let number = Number::new(reader.read()?);
                Ok(Self::read(holder, number, Read::decode(reader)?))
            }
            HEED => Ok(Self::heed(holder, Heed::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The area of the shard whose app it asks, if it does not one of the
    /// shard's own.
    #[cfg(feature = "bft")]
    pub(crate) fn place(&self) -> Option<&Prefix> {
        match &self.asked {
            Asked::Read(_, Read::App(_, call)) => call.place(),
            Asked::Read(..) | Asked::Heed(_) => None,
        }
    }

    /// The same, of the app of `area`; `None` when it reads something else, or
    /// is of the app of another area already.
    #[cfg(feature = "bft")]
    pub(crate) fn under(self, area: &Prefix) -> Option<Self> {
        let asked = match self.asked {
            Asked::Read(number, Read::App(told, call)) => {
                let Command::Call(call) = Command::Call(*call).under(area)? else {
                    return None;
                };
                Asked::Read(number, Read::App(told, Box::new(call)))
            }
            Asked::Read(..) => return None,
            heed @ Asked::Heed(_) => heed,
        };
        Some(Self { asked, ..self })
    }

    /// The answer of `replica`, which leads its shard. An app may search
    /// `index`, which the node keeps of the shard.
    pub(super) async fn answer(self, replica: &impl Replicated, index: Searched) -> Reply {
        self.answer_on(replica, index, None).await
    }

    /// The same, where whatever is read is only there while `ground` holds.
    pub(crate) async fn answer_on(
        self,
        replica: &impl Replicated,
        index: Searched,
        ground: Option<Ground>,
    ) -> Reply {
        let Some(watches) = replica.watches() else {
            return Reply::Failed("what is read here is not watched".to_owned());
        };
        match self.asked {
            Asked::Read(number, read) => {
                let watch = (self.holder, number);
                kept(replica, (&watches, watch), (read, index), ground).await
            }
            Asked::Heed(heed) => heeded(replica, (&watches, self.holder), &heed).await,
        }
    }
}

/// What a leader tells a node that keeps answers up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// Since when it watches for the node: what was watched in another reign
    /// is not any more.
    reign: Reign,
    what: What,
}

/// What of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum What {
    /// What a read came to.
    Kept(Kept),
    /// What changed.
    Changes(Changes),
}

/// What a read came to that is to be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Kept {
    /// Whether what it looked at is watched.
    pub placed: Placed,
    /// The first moment at which some of what it found is there no more
    /// though nothing changes, if there is one.
    pub until: Option<Deadline>,
    /// What it found.
    pub findings: Findings,
}

impl Kept {
    /// `findings`, which stand `until` then at most, and whose watch is as
    /// `placed` says.
    #[must_use]
    pub const fn new(placed: Placed, until: Option<Deadline>, findings: Findings) -> Self {
        Self {
            placed,
            until,
            findings,
        }
    }
}

/// What a [`Read`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Findings {
    /// What each look finds, in order.
    Sights(Vec<Sight>),
    /// What came of the call of an app.
    Outcome(Outcome),
}

impl Findings {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Sights(sights) => {
                out.push(LOOKS);
                put_sights(out, sights)
            }
            Self::Outcome(outcome) => {
                out.push(APP);
                outcome.encode(out).map_err(io::Error::other)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LOOKS => Ok(Self::Sights(read_sights(reader)?)),
            APP => Ok(Self::Outcome(Outcome::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What changed of what is watched.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Changes {
    /// Every change up to `quiet` that was not heard, and maybe later ones.
    pub words: Vec<Word>,
    /// How many are heard once these are.
    pub heard: Heard,
    /// The moment up to which these are all.
    pub quiet: Deadline,
    /// What applied where they are told: the changes of all that are among
    /// them.
    pub applied: Applied,
}

/// What applied on a replica.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// All up to this version.
    Through(Version),
    /// A transaction that began by this moment may have committed, and the
    /// shard has not heard so far.
    Open(Deadline),
}

impl Changes {
    /// `words`, after which `heard` are heard, and which are all up to `quiet`.
    #[must_use]
    pub const fn new(words: Vec<Word>, heard: Heard, quiet: Deadline) -> Self {
        Self {
            words,
            heard,
            quiet,
            applied: Applied::Through(Version::ZERO),
        }
    }

    /// The same, told once so much `applied`.
    #[must_use]
    pub fn once(self, applied: Applied) -> Self {
        Self { applied, ..self }
    }
}

impl Told {
    /// `what`, by one that watches since `reign`.
    #[must_use]
    pub const fn new(reign: Reign, what: What) -> Self {
        Self { reign, what }
    }

    /// `words`, which are all up to `quiet`, told once so much `applied`.
    fn changes(
        Words {
            reign,
            words,
            heard,
            ..
        }: Words,
        (quiet, applied): (Deadline, Applied),
    ) -> Self {
        let changes = Changes::new(words, heard, quiet).once(applied);
        Self::new(reign, What::Changes(changes))
    }

    /// The same, by one that is to know the shard as of `floor` at least: if
    /// it does not, some may have applied that it did not tell of.
    #[cfg(feature = "bft")]
    pub(crate) const fn above(mut self, floor: Version) -> Self {
        if let What::Changes(changes) = &mut self.what
            && let Applied::Through(version) = changes.applied
            && version.get() < floor.get()
        {
            changes.applied = Applied::Open(changes.quiet);
        }
        self
    }

    /// What it tells.
    #[cfg(feature = "bft")]
    pub(crate) const fn what(&self) -> &What {
        &self.what
    }

    /// Since when the leader watches, and what it tells.
    #[must_use]
    pub fn into_parts(self) -> (Reign, What) {
        (self.reign, self.what)
    }

    /// The same, of an app of `area`, as a shard of the area's own would tell
    /// it; `None` when it tells of other keys.
    #[cfg(feature = "bft")]
    pub(crate) fn known_in(self, area: &Prefix) -> Option<Self> {
        let what = match self.what {
            What::Kept(Kept {
                placed,
                until,
                findings: Findings::Outcome(outcome),
            }) => {
                let findings = Findings::Outcome(outcome.known_in(area)?);
                What::Kept(Kept::new(placed, until, findings))
            }
            What::Kept(_) => return None,
            changes @ What::Changes(_) => changes,
        };
        Some(Self::new(self.reign, what))
    }

    /// The same, but for what each who watches says of itself: two who found
    /// the same tell alike.
    #[cfg(feature = "bft")]
    pub(crate) fn plain(self) -> Self {
        let what = match self.what {
            What::Kept(kept) => What::Kept(Kept {
                placed: Placed::Watching,
                ..kept
            }),
            changes @ What::Changes(_) => changes,
        };
        Self::new(Reign::new(0), what)
    }

    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(TOLD);
        put_u64(out, self.reign.get());
        match &self.what {
            What::Kept(kept) => {
                out.push(READ);
                out.push(match kept.placed {
                    Placed::Watching => WATCHING,
                    Placed::Changed => CHANGED,
                    Placed::Full | _ => FULL,
                });
                match kept.until {
                    None => out.push(NONE),
                    Some(until) => {
                        out.push(SOME);
                        put_moment(out, until);
                    }
                }
                kept.findings.encode(out)
            }
            What::Changes(changes) => {
                out.push(HEED);
                put_u64(out, changes.heard.get());
                put_moment(out, changes.quiet);
                match changes.applied {
                    Applied::Through(version) => {
                        out.push(THROUGH);
                        put_u64(out, version.get());
                    }
                    Applied::Open(moment) => {
                        out.push(OPEN);
                        put_moment(out, moment);
                    }
                }
                put_count(out, changes.words.len())?;
                for word in &changes.words {
                    put_u64(out, word.number.get());
                    put_moment(out, word.moment);
                }
                Ok(())
            }
        }
    }

    /// Reads what [`Self::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let reign = Reign::new(reader.read()?);
        let what = match reader.read::<u8>()? {
            READ => {
                let placed = match reader.read::<u8>()? {
                    WATCHING => Placed::Watching,
                    CHANGED => Placed::Changed,
                    FULL => Placed::Full,
                    other => return Err(DecodeError::Tag(other)),
                };
                let until = match reader.read::<u8>()? {
                    NONE => None,
                    SOME => Some(Deadline::from_nanos(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                What::Kept(Kept {
                    placed,
                    until,
                    findings: Findings::decode(reader)?,
                })
            }
            HEED => {
                let heard = Heard::new(reader.read()?);
                let quiet = Deadline::from_nanos(reader.read()?);
                let applied = match reader.read::<u8>()? {
                    THROUGH => Applied::Through(Version::new(reader.read()?)),
                    OPEN => Applied::Open(Deadline::from_nanos(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                let mut words = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    let number = Number::new(reader.read()?);
                    words.push(Word::new(number, Deadline::from_nanos(reader.read()?)));
                }
                What::Changes(Changes::new(words, heard, quiet).once(applied))
            }
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(reign, what))
    }
}

fn put_u64(out: &mut Vec<u8>, number: u64) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn put_moment(out: &mut Vec<u8>, moment: Deadline) {
    put_u64(out, moment.nanos());
}

/// What `read` comes to on `replica`, and whether what it looked at is
/// watched from then on. A read that finds nothing out is answered as it is
/// alone.
async fn kept(
    replica: &impl Replicated,
    (watches, (holder, number)): (&Watches, (Holder, Number)),
    (read, index): (Read, Searched),
    ground: Option<Ground>,
) -> Reply {
    // What applies from now on is compared with what the read looks at.
    let reign = watches.hold(holder, replica.moment());
    let moment = read.moment();
    let recorder = Arc::new(Recorder::default());
    let reply = match read {
        Read::Looks(asked) => as_of::lead(replica, &asked, Some(&recorder)).await,
        // The node that asks checked who calls, as for any call of an app.
        Read::App(told, call) => {
            let beside = Beside::of(replica, index).noted_by(&recorder);
            query::lead(replica, beside, (told, *call)).await
        }
    };
    let findings = match found(reply) {
        Ok(findings) => findings,
        Err(reply) => return reply,
    };
    let placed = replica.read(|state| {
        // It told what was as of the moment, so nothing commits by then.
        let Ok(view) = state.pledged(moment).as_of(moment) else {
            return Ok((Placed::Changed, None));
        };
        if let Some(ground) = ground {
            let record = view.witnessed(Some(&*recorder)).get(&ground.key);
            let record = record.map_err(|error| Reply::Failed(error.to_string()))?;
            (ground.holds)(record.as_deref())?;
        }
        let Recorded { reads, until, .. } = recorder.recorded();
        let newest = KvStateOn::version(state.kv());
        let seen = Seen::new(view.at(), newest, |version| view.sees(version));
        let placed = watches.place((holder, reign), (number, reads), &seen);
        Ok((placed, until))
    });
    match placed.await {
        Ok(Ok((placed, until))) => {
            let kept = Kept::new(placed, until, findings);
            Reply::Told(Box::new(Told::new(reign, What::Kept(kept))))
        }
        Ok(Err(refused)) => refused,
        Err(error) => failed(error),
    }
}

/// What `reply` says that a read found.
///
/// # Errors
///
/// `reply`, when it found nothing out.
fn found(reply: Reply) -> Result<Findings, Reply> {
    if let Reply::AsOf(sights) = reply {
        Ok(Findings::Sights(sights))
    } else if let Reply::Applied(outcome) = reply {
        Ok(Findings::Outcome(outcome))
    } else {
        Err(reply)
    }
}

/// The least that a moment is past another.
const MOMENT: Duration = Duration::from_nanos(1);

/// What changed of what `holder` has watched, as `heed` asks: it does not
/// wait.
async fn heeded(
    replica: &impl Replicated,
    (watches, holder): (&Watches, Holder),
    heed: &Heed,
) -> Reply {
    watches.leave(holder, &heed.left);
    let pledged = match heed.until {
        Until::Moment(past) => match replica.pledge(past.max(replica.moment())).await {
            Ok(pledged) => pledged,
            Err(error) => return failed(error),
        },
        Until::Applied(_) => Deadline::ZERO,
    };
    // The words are read after the moment is closed: they are all by then. They
    // are also all of what applied, as a read finds it.
    let told = replica.read(|state| {
        let past = match heed.until {
            Until::Moment(past) => past.max(replica.moment()),
            // Whatever began here did by the clock of what applied, which may be
            // ahead of the replica's.
            Until::Applied(past) => past.unwrap_or_else(|| state.kv().now()),
        };
        let quiet = match state.pledged(pledged).as_of(past) {
            Ok(_) => past,
            Err(Unsettled::Open { closed }) => closed,
            Err(Unsettled::Forgotten | _) => Deadline::ZERO,
        };
        let applied = if state.kv().may_change_before(past.after(MOMENT)) {
            Applied::Open(past)
        } else {
            Applied::Through(KvStateOn::version(state.kv()))
        };
        let words = watches.words(holder, heed.heard, replica.moment());
        Told::changes(words, (quiet, applied))
    });
    told.await
        .map_or_else(failed, |told| Reply::Told(Box::new(told)))
}
