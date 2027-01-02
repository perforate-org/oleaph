//! Calls of apps across shards, run ahead at the shard that holds the first
//! of their keys, as [`Call::Rehearse`](crate::remote::Call::Rehearse) asks for.
//!
//! A client that coordinates a call across Byzantine fault tolerant shards
//! needs no copy of the app: the members of one of the shards hold it, and
//! run it for the client, on their own keys and graph and on what the client
//! read from the other shards. Where the call reaches a key or a vertex of
//! another shard the client did not read yet, they say which. Nothing is written: every
//! shard runs the call again on all it read before it prepares its part
//! ([`Claim`](oleaph_storage::Claim)).
//!
//! ```text
//! rehearse  = u64(at) u64(now) bytes(command) scout
//! rehearsed = 0 bytes(key) | 1 span
//!           | 2 release came scout u32(count) bytes(key)* answers
//!           | 3 u32(count) (graph read)*    at least one
//! came      = 0 outcome | 1 | 2
//! ```

use std::collections::BTreeSet;
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
use oleaph_graph::{Finding, GraphRead, Roster, Vgp, found};
use oleaph_shard::Look;
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, Answers, Chance, Command, Deadline, Graphing as _, Holding, KvOp, KvStateOn, Leaving,
    Lifetime, Limit, Medium, Metered, Missing, Outcome, Release, Scout, Scouting, Spans, Stamp,
    Version, View, Wanted, Window, run_apart,
};

use super::held_apart;
use crate::remote::{ASKED, REHEARSE, REHEARSED, Reply, put_count};
use crate::remote::{put_sender, read_sender};
use oleaph_turns::Whose;

/// The most bytes of keys and values a call across shards reads on the
/// shard that runs it ahead: with what it reads elsewhere, all goes to
/// every shard in one command, of 4 MiB at most.
const MOST_READ: usize = 2 << 20;

/// The most bytes that what it finds in the graph there takes, beside.
const MOST_DRAWN: usize = 1 << 20;

const LACKS_KEYS: u8 = 0;
const LACKS_WINDOWS: u8 = 1;
const RAN: u8 = 2;
const LACKS_GRAPH: u8 = 3;
const LACKS_LISTED: u8 = 4;

/// A call of an app to run ahead at a version of the shard and at a moment
/// its client names, on what the client read from other shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rehearse {
    at: Version,
    now: Deadline,
    chance: Chance,
    call: oleaph_storage::Call,
    read: Scout,
}

impl Rehearse {
    /// `call` at version `at`, told that it is `now`, where other shards
    /// hold what `read` says; `None` when it is not a call of an app the
    /// shard has installed.
    ///
    /// The caller it names is not proved: whoever may ask could read the
    /// keys the call reads one by one, and nothing is written for it.
    #[must_use]
    pub fn new(
        (at, now): (Version, Deadline),
        call: oleaph_storage::Call,
        read: Scout,
    ) -> Option<Self> {
        let runs = call.app_name().is_some() && call.body().is_none();
        runs.then_some(Self {
            at,
            now,
            chance: Chance::Call,
            call,
            read,
        })
    }

    /// The same, drawing of `chance`, as far as whoever asks it may choose that
    /// ([`chance_of`](oleaph_storage::Call::chance_of)).
    #[must_use]
    pub fn drawing_from(self, chance: Chance) -> Self {
        let chance = self.call.chance_of(chance);
        Self { chance, ..self }
    }

    /// The call.
    #[cfg(feature = "bft")]
    pub(crate) const fn call(&self) -> &oleaph_storage::Call {
        &self.call
    }

    /// The same of `call`, which is this one with what it was answered.
    #[cfg(feature = "bft")]
    #[must_use]
    pub(crate) fn recalling(self, call: oleaph_storage::Call) -> Self {
        Self { call, ..self }
    }

    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(REHEARSE);
        out.extend_from_slice(&self.at.get().to_le_bytes());
        out.extend_from_slice(&self.now.nanos().to_le_bytes());
        self.chance.encode(out);
        let encoded = Command::Call(self.call.clone())
            .encode()
            .map_err(io::Error::other)?;
        put_bytes(out, encoded.payload())?;
        put_sender(out, self.call.sender());
        self.read.encode(out).map_err(io::Error::other)
    }

    /// Reads what [`Rehearse::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let at = Version::new(reader.read()?);
        let now = Deadline::from_nanos(reader.read()?);
        let chance = Chance::decode(reader)?;
        let Command::Call(call) = Command::decode(ASKED, reader.bytes()?)? else {
            return Err(DecodeError::Invalid);
        };
        let call = call.sent_from(read_sender(reader)?);
        let asked = Self::new((at, now), call, Scout::decode(reader)?);
        Ok(asked.ok_or(DecodeError::Invalid)?.drawing_from(chance))
    }

    /// The answer of `replica`, whose clock says `clock`.
    pub(crate) async fn answer(self, replica: &impl Replicated, clock: Deadline) -> Reply {
        if !self.now.is_near(clock) {
            return Reply::Failed("the client's clock is wrong".to_owned());
        }
        let whose = self.call.whose(replica.shard().space().get());
        held_apart(
            (replica, whose),
            // What the shard does not hold, the answer says it lacks.
            |_keys| true,
            |reply| reply,
            move |state| {
                let (kv, keys) = (state.kv(), state.shard().keys());
                Ok(match kv.view(self.at) {
                    Ok(view) => {
                        let home = Home::new(view, keys, self.read.clone());
                        let near = Near {
                            look: state.look(self.at),
                            left: Some(MOST_DRAWN),
                        };
                        Ok(self.run((kv, whose), home, near)?)
                    }
                    Err(unreadable) => Err(unreadable),
                })
            },
        )
        .await
    }

    /// What the call, which is `whose`, comes to on `kv`, whose keys and all the client read
    /// `home` holds, and on the shard's graph, `near`.
    fn run<M: Medium>(
        &self,
        (kv, whose): (&KvStateOn<M>, Whose),
        mut home: Home<'_, M>,
        mut near: Near<'_>,
    ) -> Result<Reply, M::Error>
    where
        M::Error: Send,
    {
        let aborted = |abort| Reply::Applied(Outcome::Aborted(abort));
        let kept = match kv.resolve(&self.call, self.now)? {
            Ok(kept) => kept.aside(whose).drawing_from(self.chance),
            Err(abort) => return Ok(aborted(abort)),
        };
        let Some(release) = kept.release() else {
            return Ok(aborted(Abort::Uninstalled));
        };
        // Where it awaits an answer, it stops, for the shards to hold what it
        // touched.
        let call = self.call.clone().awaiting();
        let ran = run_apart(
            &call,
            self.now,
            (&mut home, &mut |read| near.find(read)),
            &kept,
        );
        let too_much = |most: usize, of: &str| {
            Reply::Failed(format!(
                "a call across shards reads {most} bytes{of} at most"
            ))
        };
        if near.left.is_none() {
            return Ok(too_much(MOST_DRAWN, " of the graph"));
        }
        let (mut ran, drawn) = match ran {
            Ok(Ok(ran)) => ran,
            Ok(Err(abort)) => return Ok(aborted(abort)),
            Err(Stopped::Lacks(missing)) => {
                return Ok(Reply::Rehearsed(Box::new(Rehearsed::Lacks(missing))));
            }
            Err(Stopped::Full) => return Ok(too_much(MOST_READ, "")),
            Err(Stopped::Medium(error)) => return Err(error),
        };
        let (burned, halted) = (ran.burned(), ran.take_halted());
        let (reply, wrote, asked, stopped) = ran.into_parts();
        let (came, writes) = match (halted, stopped) {
            (Some((wanted, so_far)), _) => (Rehearsal::awaits(&wanted), so_far),
            (None, Some(abort)) => return Ok(aborted(abort)),
            (None, None) => (Came::Ended(Metered::new(reply.clone(), burned)), wrote),
        };
        // The partitions it changed, by the keys they go with.
        let drawn: BTreeSet<Vgp> = drawn.vgps().collect();
        let drawn = drawn.into_iter().map(beside);
        let left = Leaving::of(&self.call, &reply, asked);
        let written = writes.ops().iter().map(KvOp::key).map(<[u8]>::to_vec);
        let written = written.chain(drawn.map(Vec::from)).chain(left.homes());
        Ok(Reply::Rehearsed(Box::new(Rehearsed::Ran(Box::new(
            Rehearsal {
                release,
                came,
                read: home.read,
                written: written.collect(),
                answers: self.call.answers().cloned(),
            },
        )))))
    }
}

/// How a call run ahead came out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a call runs to its end or it does not; its client handles both"
)]
pub enum Rehearsed {
    /// It stopped at what another shard holds, for its client to read and
    /// send along the next time.
    Lacks(Missing),
    /// It ran to its end, or until it awaits an answer.
    Ran(Box<Rehearsal>),
}

/// What a call run ahead came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a call ends, or awaits an answer; its client handles both"
)]
pub enum Came {
    /// It ran to its end, and came to this.
    Ended(Metered),
    /// It awaits the answers to requests, which can be sent again. So nothing
    /// holds what it touched meanwhile.
    Looks,
    /// It awaits the answers to requests, one of which cannot be taken back:
    /// what it touched is held until it is done.
    Pays,
}

/// A call run ahead, to its end or until it awaits an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rehearsal {
    release: Release,
    came: Came,
    read: Scout,
    written: Vec<Vec<u8>>,
    answers: Option<Answers>,
}

impl Rehearsal {
    /// A call of `release` of its app, that came to `came`,
    /// read `read` and wrote the keys `written`: for a partition of the
    /// graph it changed, the first of the slot it goes with, and for what
    /// else it leaves on a shard, the key that goes with
    /// ([`Leaving::homes`]).
    #[must_use]
    pub const fn new(release: Release, came: Came, read: Scout, written: Vec<Vec<u8>>) -> Self {
        Self {
            release,
            came,
            read,
            written,
            answers: None,
        }
    }

    /// The same, of a call that ran with the `answers` that came before, as the
    /// shard tells.
    #[must_use]
    pub fn with_answers(self, answers: Option<Answers>) -> Self {
        Self { answers, ..self }
    }

    /// What a call came to that stopped for the answers to `wanted`.
    fn awaits(wanted: &Wanted) -> Came {
        if wanted.only_reads() {
            Came::Looks
        } else {
            Came::Pays
        }
    }

    /// What it came to.
    #[must_use]
    pub const fn came(&self) -> &Came {
        &self.came
    }

    /// What it was answered before it ran, as the shard tells.
    #[must_use]
    pub const fn answers(&self) -> Option<&Answers> {
        self.answers.as_ref()
    }

    /// The keys it wrote, in the order it wrote them, and then those of the
    /// partitions it changed and of what else it leaves.
    #[must_use]
    pub fn written(&self) -> &[Vec<u8>] {
        &self.written
    }

    /// All it read.
    pub(crate) const fn read(&self) -> &Scout {
        &self.read
    }

    /// The version of the app that ran, what it came to, and all it read.
    #[must_use]
    pub fn into_parts(self) -> (Release, Came, Scout) {
        (self.release, self.came, self.read)
    }
}

impl Came {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, ended) = match self {
            Self::Ended(ended) => (0, Some(ended)),
            Self::Looks => (1, None),
            Self::Pays => (2, None),
        };
        out.push(tag);
        let Some(ended) = ended else {
            return Ok(());
        };
        let called = Outcome::Called {
            at: Stamp::new(Version::ZERO, Deadline::ZERO),
            reply: ended.clone().into_reply(),
            burned: ended.burned(),
        };
        called.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => match Outcome::decode(reader)? {
                Outcome::Called { reply, burned, .. } => {
                    Ok(Self::Ended(Metered::new(reply, burned)))
                }
                Outcome::Aborted(_) | _ => Err(DecodeError::Invalid),
            },
            1 => Ok(Self::Looks),
            2 => Ok(Self::Pays),
            _ => Err(DecodeError::Invalid),
        }
    }
}

impl Rehearsed {
    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(REHEARSED);
        match self {
            Self::Lacks(Missing::Keys(keys)) => {
                out.push(LACKS_KEYS);
                put_count(out, keys.len())?;
                keys.iter().try_for_each(|key| put_bytes(out, key))
            }
            Self::Lacks(Missing::Windows(windows)) => {
                out.push(LACKS_WINDOWS);
                put_count(out, windows.len())?;
                windows.iter().try_for_each(|window| window.encode(out))
            }
            Self::Lacks(Missing::Graph(reads)) => {
                out.push(LACKS_GRAPH);
                put_count(out, reads.len())?;
                for read in reads {
                    read.encode(out);
                }
                Ok(())
            }
            Self::Lacks(Missing::Listed(roster)) => {
                out.push(LACKS_LISTED);
                roster.encode(out);
                Ok(())
            }
            Self::Lacks(Missing::Result(_)) => {
                Err(io::Error::other("a member looks for no results"))
            }
            Self::Ran(rehearsal) => {
                out.push(RAN);
                rehearsal.release.encode(out);
                rehearsal.came.encode(out)?;
                rehearsal.read.encode(out).map_err(io::Error::other)?;
                put_count(out, rehearsal.written.len())?;
                rehearsal
                    .written
                    .iter()
                    .try_for_each(|key| put_bytes(out, key))?;
                Answers::put(rehearsal.answers(), out).map_err(io::Error::other)
            }
        }
    }

    /// Reads what [`Rehearsed::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            LACKS_KEYS => {
                let mut keys = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    keys.push(reader.bytes()?.to_vec());
                }
                if keys.is_empty() {
                    return Err(DecodeError::Invalid);
                }
                Self::Lacks(Missing::Keys(keys))
            }
            LACKS_WINDOWS => {
                let mut windows = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    windows.push(Window::decode(reader)?);
                }
                if windows.is_empty() {
                    return Err(DecodeError::Invalid);
                }
                Self::Lacks(Missing::Windows(windows))
            }
            LACKS_GRAPH => {
                let mut reads = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    reads.push(GraphRead::decode(reader)?);
                }
                if reads.is_empty() {
                    return Err(DecodeError::Invalid);
                }
                Self::Lacks(Missing::Graph(reads))
            }
            LACKS_LISTED => Self::Lacks(Missing::Listed(Roster::decode(reader)?)),
            RAN => {
                let release = Release::decode(reader)?;
                let came = Came::decode(reader)?;
                let read = Scout::decode(reader)?;
                let mut written = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    written.push(reader.bytes()?.to_vec());
                }
                let ran = Rehearsal::new(release, came, read, written);
                Self::Ran(Box::new(ran.with_answers(Answers::read(reader)?)))
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Why a call run ahead stopped.
#[derive(Debug, PartialEq, Eq)]
enum Stopped<E> {
    /// At what another shard holds.
    Lacks(Missing),
    /// It read more than it may.
    Full,
    /// The shard's own keys could not be read.
    Medium(E),
}

/// The graph of the shard that runs a call ahead, as of a version, of which
/// the call reads so many bytes.
struct Near<'state> {
    look: Look<'state>,
    /// The bytes it may find yet, `None` once it found more.
    left: Option<usize>,
}

impl Near<'_> {
    /// What `read` finds.
    fn find(&mut self, read: &GraphRead) -> Result<Finding, Abort> {
        let finding = self.look.read(read)?;
        let mut bytes = Vec::new();
        let size = found::encode(&finding, &mut bytes).map(|()| bytes.len());
        self.left = size
            .ok()
            .zip(self.left)
            .and_then(|(spent, left)| left.checked_sub(spent));
        // What the call is stopped with, its client is not told.
        self.left.map_or(Err(Abort::Exhausted), |_| Ok(finding))
    }
}

/// The keys of the shard that runs a call ahead, as of a version, and what
/// its client read of others: what the call reads of the shard joins what
/// the client read.
struct Home<'state, M> {
    view: View<'state, M>,
    keys: &'state Spans,
    read: Scout,
    /// The bytes it may read of the shard yet.
    left: usize,
}

impl<'state, M: Medium> Home<'state, M> {
    const fn new(view: View<'state, M>, keys: &'state Spans, read: Scout) -> Self {
        Self {
            view,
            keys,
            read,
            left: MOST_READ,
        }
    }

    /// Reads what the shard holds of `missing`, if it holds any.
    fn fill(&mut self, missing: Missing) -> Result<(), Stopped<M::Error>> {
        match missing {
            Missing::Keys(keys) => {
                let (held, others): (Vec<_>, _) =
                    keys.into_iter().partition(|key| self.keys.contains(key));
                for key in held {
                    let value = self.view.get(&key).map_err(Stopped::Medium)?;
                    let value = value.map(std::borrow::Cow::into_owned);
                    self.spend((&key, value.as_deref().unwrap_or_default()))?;
                    self.read.read(key, value);
                }
                if others.is_empty() {
                    Ok(())
                } else {
                    Err(Stopped::Lacks(Missing::Keys(others)))
                }
            }
            Missing::Windows(asked) => {
                let held: Vec<_> = asked.iter().flat_map(|of| own(self.keys, of)).collect();
                if held.is_empty() {
                    return Err(Stopped::Lacks(Missing::Windows(asked)));
                }
                held.iter().try_for_each(|own| self.scan(own))
            }
            missing @ (Missing::Graph(_) | Missing::Listed(_) | Missing::Result(_)) => {
                Err(Stopped::Lacks(missing))
            }
        }
    }

    /// Reads what `own` asks for, all of which the shard holds.
    fn scan(&mut self, own: &Window) -> Result<(), Stopped<M::Error>> {
        let mut entries = Vec::new();
        for entry in self.view.window(own) {
            let (key, value) = entry.map_err(Stopped::Medium)?;
            self.spend((&key, &value))?;
            entries.push((key.into_owned(), value.into_owned()));
        }
        if let Some(covered) = own.covered(&entries) {
            self.read.scanned(&covered, entries);
        }
        Ok(())
    }

    /// Counts an entry it read.
    fn spend(&mut self, (key, value): (&[u8], &[u8])) -> Result<(), Stopped<M::Error>> {
        let bytes = key.len().saturating_add(value.len());
        self.left = self.left.checked_sub(bytes).ok_or(Stopped::Full)?;
        Ok(())
    }

    /// What `ask` finds, once all it asks for that the shard holds is read.
    fn answered<T>(
        &mut self,
        mut ask: impl FnMut(&mut Scout) -> Result<T, Missing>,
    ) -> Result<T, Stopped<M::Error>> {
        // Each time it reads more of what the shard holds, and in the end all
        // that is asked for, or stops where nothing missing is to be had here:
        // what is missing still, once read, is not.
        let mut filled = None;
        loop {
            match ask(&mut self.read) {
                Ok(found) => return Ok(found),
                Err(missing) if filled.as_ref() == Some(&missing) => return Err(missing.into()),
                Err(missing) => {
                    self.fill(missing.clone())?;
                    filled = Some(missing);
                }
            }
        }
    }
}

/// What to read of `keys`, those a shard holds, for `window`: all of them it
/// asks for, or, with a limit, those that come first of it, if they are held.
fn own(keys: &Spans, window: &Window) -> Vec<Window> {
    let of = |span| Window::new(span, window.order(), window.limit());
    if window.limit() == Limit::NONE {
        let asked = Spans::from(window.span());
        return asked.within(keys).iter().map(of).collect();
    }
    let first = keys.leading(window.span(), window.order());
    first.map(of).into_iter().collect()
}

impl<M: Medium> Scouting for Home<'_, M> {
    fn scout(&mut self) -> &mut Scout {
        &mut self.read
    }
}

impl<E> From<Missing> for Stopped<E> {
    fn from(missing: Missing) -> Self {
        Self::Lacks(missing)
    }
}

impl<M: Medium> Holding for Home<'_, M> {
    type Error = Stopped<M::Error>;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Self::Error> {
        self.answered(|read| read.held(key))
    }

    fn beside(
        &mut self,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<(Vec<u8>, Lifetime)>>, Self::Error> {
        self.answered(|read| read.beside(keys))
    }

    fn windows(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Vec<(Vec<u8>, Vec<u8>)>>>, Self::Error> {
        self.answered(|read| read.windows(windows, most))
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Self::Error> {
        self.answered(|read| read.keys_between(start, end))
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Self::Error> {
        self.answered(|read| read.nth_between(start, end, index))
    }

    fn count_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<u64, Self::Error> {
        self.answered(|read| read.count_between(start, end))
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::{Excluded, Included};

    use futures_util::FutureExt as _;
    use oleaph_consensus::{Replicated as _, Route};
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Abort, Call, Command, Deadline, Delivery, Digest, End, Holding as _, Interpreted, Limit,
        MessageId, Metered, Missing, Outcome, Scout, Span, Version, Window, WriteBatch,
    };

    use lara_graph::NodeLabel;
    use oleaph_codec::Order;
    use oleaph_graph::{Answer, Applied, Change, Found, GraphRead, Vgp, found};

    use super::{Came, Home, MOST_READ, Near, Rehearsal, Rehearse, Rehearsed, Stopped};
    use crate::fixture::call;
    use crate::remote::Reply;
    use crate::remote::tests::{Fake, NOW, applied, with_app};

    /// The shard of the keys before `app/shop/m`, with the app, and `a` at
    /// 1.
    fn home() -> Fake {
        let start = Span::new("", End::Before(b"app/shop/m".to_vec())).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(5), start, Epoch::new(1));
        let replica = Fake::of(shard, Route::Here);
        let put = Command::Kv(WriteBatch::new().put("app/shop/a", "1"));
        assert!(matches!(replica.apply(put), Outcome::Committed(_)));
        with_app(replica, b"shop")
    }

    /// What the app's procedure `name` with `args` comes to, run ahead on
    /// `replica` at its newest version, where other shards hold `read`.
    fn rehearsed(replica: &Fake, (name, args): (&str, &[&str]), read: Scout) -> Reply {
        let when = (applied(replica), Deadline::from_millis(NOW));
        asked(
            replica,
            &Rehearse::new(when, call(name, args), read).unwrap(),
        )
    }

    fn asked(replica: &Fake, rehearse: &Rehearse) -> Reply {
        let answer = rehearse.clone().answer(replica, Deadline::from_millis(NOW));
        answer.now_or_never().unwrap()
    }

    fn lacks(missing: Missing) -> Reply {
        Reply::Rehearsed(Box::new(Rehearsed::Lacks(missing)))
    }

    /// It replied `reply`, and burned `burned`.
    fn ran((reply, burned): (&str, u64), read: Scout, written: &[&str]) -> Reply {
        let written = written.iter().map(|key| key.as_bytes().to_vec()).collect();
        let reply = Metered::new(Interpreted::Replied(reply.as_bytes().to_vec()), burned);
        let came = Came::Ended(reply);
        let ran = Rehearsal::new(Digest::component(b"shop").into(), came, read, written);
        Reply::Rehearsed(Box::new(Rehearsed::Ran(Box::new(ran))))
    }

    #[test]
    fn a_call_runs_on_the_shard_s_keys_and_those_its_client_read() {
        let replica = home();
        let before = applied(&replica);
        let mut read = Scout::default();
        read.read(b"app/shop/a".to_vec(), Some(b"1".to_vec()));
        let copy = ("copy", ["app/shop/a", "app/shop/z"].as_slice());
        assert_eq!(
            rehearsed(&replica, copy, Scout::default()),
            ran(("1", 2), read, &["app/shop/z"])
        );
        let back = ("copy", ["app/shop/z", "app/shop/a"].as_slice());
        assert_eq!(
            rehearsed(&replica, back, Scout::default()),
            lacks(Missing::Keys(vec![b"app/shop/z".to_vec()])),
            "another shard's key"
        );
        let mut others = Scout::default();
        others.read(b"app/shop/z".to_vec(), Some(b"26".to_vec()));
        assert_eq!(
            rehearsed(&replica, back, others.clone()),
            ran(("26", 4), others, &["app/shop/a"])
        );
        assert_eq!(applied(&replica), before, "nothing is written");
    }

    #[test]
    fn a_span_past_the_shard_is_read_up_to_its_end() {
        let replica = home();
        let past = Span::new("app/shop/m", End::past_prefix(b"app/shop/")).unwrap();
        assert_eq!(
            rehearsed(&replica, ("all", &[]), Scout::default()),
            lacks(Missing::Windows(vec![past.clone().into()])),
            "what lies past the shard"
        );
        let entry = |key: &str, value: &str| (key.as_bytes().to_vec(), value.as_bytes().to_vec());
        let mut others = Scout::default();
        others.scanned(&past, vec![entry("app/shop/z", "26")]);
        let mut read = others.clone();
        let own = Span::new("app/shop/", End::Before(b"app/shop/m".to_vec())).unwrap();
        read.scanned(&own, vec![entry("app/shop/a", "1")]);
        assert_eq!(
            rehearsed(&replica, ("all", &[]), others),
            ran(("126", 203), read, &[])
        );
    }

    #[test]
    fn of_several_spans_those_are_lacking_that_the_shard_does_not_hold() {
        let replica = home();
        let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
        let read = replica.read(|state| {
            let view = state.kv().latest();
            let mut home = Home::new(view, state.shard().keys(), Scout::default());
            let spans = [
                span("app/shop/a", "app/shop/b"),
                span("app/shop/y", "app/shop/z"),
            ];
            home.windows(&spans.map(Window::from), 9)
        });
        let Err(Stopped::Lacks(Missing::Windows(lacks))) = read.now_or_never().unwrap().unwrap()
        else {
            panic!("one is another shard's")
        };
        assert_eq!(lacks, [span("app/shop/y", "app/shop/z").into()]);
    }

    #[test]
    fn a_window_reads_no_more_of_the_shard_than_it_asks_for() {
        let held = Span::new("", End::Before(b"app/shop/m".to_vec())).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(5), held, Epoch::new(1));
        let replica = Fake::of(shard, Route::Here);
        let batch = ["a", "b", "c", "d"]
            .into_iter()
            .fold(WriteBatch::new(), |batch, key| {
                batch.put(format!("app/shop/{key}"), "1")
            });
        let put = replica.apply(Command::Kv(batch));
        assert!(matches!(put, Outcome::Committed(_)), "{put:?}");
        let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
        let entry = |key: &str| (format!("app/shop/{key}").into_bytes(), b"1".to_vec());
        let read = |of: &Span, order, most| {
            let window = Window::new(of.clone(), order, Limit::entries(most));
            let read = replica.read(|state| {
                let view = state.kv().latest();
                let mut home = Home::new(view, state.shard().keys(), Scout::default());
                let found = home.windows(&[window], 9);
                (
                    found.map_err(|stopped| matches!(stopped, Stopped::Lacks(_))),
                    home.read,
                )
            });
            read.now_or_never().unwrap().unwrap()
        };
        let (own, past) = (
            span("app/shop/", "app/shop/m"),
            span("app/shop/b", "app/shop/z"),
        );
        for (order, keys, covered) in [
            (
                Order::Ascending,
                ["a", "b"],
                span("app/shop/", "app/shop/b\0"),
            ),
            (
                Order::Descending,
                ["d", "c"],
                span("app/shop/c", "app/shop/m"),
            ),
        ] {
            let entries = keys.map(entry).to_vec();
            let mut scout = Scout::default();
            scout.scanned(&covered, entries.clone());
            assert_eq!(read(&own, order, 2), (Ok(Some(vec![entries])), scout));
        }
        let first = read(&past, Order::Ascending, 2).0;
        assert_eq!(first, Ok(Some(vec![vec![entry("b"), entry("c")]])));
        let last = read(&past, Order::Descending, 2);
        assert_eq!(
            last,
            (Err(true), Scout::default()),
            "another shard's come first"
        );
    }

    #[test]
    fn what_is_missing_still_once_it_was_read_is_not_read_again() {
        let replica = home();
        let missing = Missing::Keys(vec![b"app/shop/a".to_vec()]);
        let read = replica.read(|state| {
            let view = state.kv().latest();
            let mut home = Home::new(view, state.shard().keys(), Scout::default());
            let mut asks = 0..2;
            let found = home.answered(|_read| match asks.next() {
                Some(_) => Err(missing.clone()),
                None => Ok(()),
            });
            found.map_err(|stopped| matches!(stopped, Stopped::Lacks(_)))
        });
        assert_eq!(read.now_or_never().unwrap().unwrap(), Err(true));
    }

    #[test]
    fn keys_are_counted_and_picked_among_the_shard_s_and_those_read() {
        let replica = home();
        let past = Span::new("app/shop/m", End::past_prefix(b"app/shop/")).unwrap();
        let mut others = Scout::default();
        let entry = |key: &str| (key.as_bytes().to_vec(), Vec::new());
        others.scanned(&past, vec![entry("app/shop/y"), entry("app/shop/z")]);
        let read = replica.read(|state| {
            let view = state.kv().latest();
            let mut home = Home::new(view, state.shard().keys(), others);
            let (first, end) = (b"app/shop/".as_slice(), b"app/shop0".as_slice());
            let all = || (Included(first), Excluded(end));
            let nth = [0, 2, 3].map(|index| home.nth_between(all().0, all().1, index));
            (home.count_between(all().0, all().1), nth)
        });
        let key = |key: &str| Ok(Some(key.as_bytes().to_vec()));
        let picked = [key("app/shop/a"), key("app/shop/z"), Ok(None)];
        assert_eq!(read.now_or_never().unwrap().unwrap(), (Ok(3), picked));
    }

    #[test]
    fn a_call_run_ahead_strays_nowhere_and_tells_where_it_leaves_what_it_asks_for() {
        let replica = home();
        let aborted = |abort| Reply::Applied(Outcome::Aborted(abort));
        let stray = ("put", ["elsewhere"].as_slice());
        assert_eq!(
            rehearsed(&replica, stray, Scout::default()),
            aborted(Abort::Undeclared(b"elsewhere".to_vec()))
        );
        for (procedure, args, leaves) in [
            ("say", &[][..], &["app/shop/"][..]),
            ("later", &["z", "b"], &["app/shop/z", "app/shop/b"]),
        ] {
            let ran = rehearsed(&replica, (procedure, args), Scout::default());
            let Reply::Rehearsed(ran) = ran else {
                panic!("{ran:?}");
            };
            let Rehearsed::Ran(ran) = *ran else {
                panic!("{ran:?}");
            };
            let leaves: Vec<_> = leaves.iter().map(|key| key.as_bytes().to_vec()).collect();
            assert_eq!(ran.written(), leaves, "{procedure}");
        }
        let bare = Fake::of(replica_shard(), Route::Here);
        assert_eq!(
            rehearsed(&bare, stray, Scout::default()),
            aborted(Abort::Uninstalled)
        );
    }

    fn replica_shard() -> Shard {
        Shard::whole(SpaceId::DEFAULT, ShardId::new(5))
    }

    #[test]
    fn a_call_reads_so_many_bytes_of_the_shard_that_runs_it() {
        let key = "app/shop/n";
        let room = MOST_READ - key.len();
        for (length, fits) in [(room, true), (room + 1, false)] {
            let replica = Fake::of(replica_shard(), Route::Here);
            let value = vec![b'1'; length];
            let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, value)));
            let replica = with_app(replica, b"shop");
            for asks in [("all", [].as_slice()), ("copy", &[key])] {
                let reply = rehearsed(&replica, asks, Scout::default());
                assert_eq!(matches!(reply, Reply::Rehearsed(_)), fits, "{length}");
                assert_eq!(matches!(reply, Reply::Failed(_)), !fits, "{length}");
            }
        }
    }

    /// What a call finds in the graph there takes so many bytes, all its
    /// reads together: one more, and it is told nothing.
    #[test]
    fn a_call_finds_so_many_bytes_in_the_graph_of_the_shard_that_runs_it() {
        let replica = Fake::of(replica_shard(), Route::Here);
        let add = Change::AddNode {
            vgp: Vgp::new(3),
            labels: vec![NodeLabel::new(2)],
        };
        let outcome = replica.apply(Command::Graph(add));
        let Outcome::Graphed {
            answer: Answer::Applied(Applied::Added(vertex)),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        let read = GraphRead::Labels(vertex);
        let finding = Ok(Found::Labels(vec![NodeLabel::new(2)]));
        let mut bytes = Vec::new();
        found::encode(&finding, &mut bytes).unwrap();
        let size = bytes.len();
        let looked = |left: usize| {
            let looked = replica.read(|state| {
                let look = state.look(state.kv().version());
                let mut near = Near {
                    look,
                    left: Some(left),
                };
                let twice = [near.find(&read), near.find(&read)];
                (twice, near.left)
            });
            looked.now_or_never().unwrap().unwrap()
        };
        let stopped = || Err(Abort::Exhausted);
        let found = || Ok(finding.clone());
        assert_eq!(looked(2 * size), ([found(), found()], Some(0)));
        assert_eq!(looked(2 * size - 1), ([found(), stopped()], None));
        assert_eq!(looked(size - 1), ([stopped(), stopped()], None), "for good");
    }

    #[test]
    fn a_call_run_ahead_is_told_the_moment_its_client_names_near_the_clock() {
        let replica = home();
        let at = applied(&replica);
        let at_moment = |now| {
            let get = call("get", &["app/shop/a"]);
            let when = (at, Deadline::from_millis(now));
            asked(
                &replica,
                &Rehearse::new(when, get, Scout::default()).unwrap(),
            )
        };
        let mut read = Scout::default();
        read.read(b"app/shop/a".to_vec(), Some(b"1".to_vec()));
        assert_eq!(
            at_moment(NOW + 9),
            ran((&format!("1@{}", NOW + 9), 1), read, &[])
        );
        assert!(matches!(at_moment(0), Reply::Failed(why) if why.contains("clock")));
        let ahead = (Version::new(at.get() + 1), Deadline::from_millis(NOW));
        let early = Rehearse::new(ahead, call("all", &[]), Scout::default()).unwrap();
        assert!(matches!(
            asked(&replica, &early),
            Reply::Refused(Abort::Unreadable(_))
        ));
    }

    #[test]
    fn only_an_app_s_call_runs_ahead() {
        let runs = |call: Call| {
            let when = (Version::new(1), Deadline::from_millis(1));
            Rehearse::new(when, call, Scout::default()).is_some()
        };
        assert!(runs(call("put", &["a"])));
        assert!(!runs(call("put", &["a"]).with_body(b"x".to_vec())));
        let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(9));
        assert!(runs(call("put", &["a"]).delivering(delivery)));
        let digest = Digest::component(b"x");
        assert!(!runs(Call::procedure(
            digest,
            b"put".to_vec(),
            Vec::new(),
            Vec::new()
        )));
    }
}
