//! Calls of apps across shards, run ahead at the shard that holds the first
//! of their keys, as [`Call::Rehearse`](crate::remote::Call::Rehearse) asks for.
//!
//! A client that coordinates a call across Byzantine fault tolerant shards
//! needs no copy of the app: the members of one of the shards hold it, and
//! run it for the client, on their own keys and on what the client read
//! from the other shards. Where the call reaches a key of another shard
//! the client did not read yet, they say which. Nothing is written: every
//! shard runs the call again on all it read before it prepares its part
//! ([`Claim`](oleaph_storage::Claim)).
//!
//! ```text
//! rehearse  = u64(at) u64(now) bytes(command) scout
//! rehearsed = 0 bytes(key) | 1 span
//!           | 2 digest outcome scout u32(count) bytes(key)*
//! ```

use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
use oleaph_storage::{
    Abort, Command, Deadline, Digest, Holding, Interpreted, KvOp, KvStateOn, Lifetime, Medium,
    Missing, Outcome, Scout, Span, Spans, Version, View,
};

use super::held;
use crate::remote::{REHEARSE, REHEARSED, Reply, bounds, put_count};

/// The most bytes of keys and values a call across shards reads on the
/// shard that runs it ahead: with what it reads elsewhere, all goes to
/// every shard in one command, of 4 MiB at most.
const MOST_READ: usize = 2 << 20;

const LACKS_KEY: u8 = 0;
const LACKS_SPAN: u8 = 1;
const RAN: u8 = 2;

/// A call of an app to run ahead at a version of the shard and at a moment
/// its client names, on what the client read from other shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rehearse {
    at: Version,
    now: Deadline,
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
        let runs = call.app_name().is_some() && call.body().is_none() && call.delivery().is_none();
        runs.then_some(Self {
            at,
            now,
            call,
            read,
        })
    }

    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(REHEARSE);
        out.extend_from_slice(&self.at.get().to_le_bytes());
        out.extend_from_slice(&self.now.millis().to_le_bytes());
        let encoded = Command::Call(self.call.clone())
            .encode()
            .map_err(io::Error::other)?;
        put_bytes(out, encoded.payload())?;
        self.read.encode(out).map_err(io::Error::other)
    }

    /// Reads what [`Rehearse::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let at = Version::new(reader.read()?);
        let now = Deadline::new(reader.read()?);
        let Command::Call(call) = Command::decode(reader.bytes()?)? else {
            return Err(DecodeError::Invalid);
        };
        Self::new((at, now), call, Scout::decode(reader)?).ok_or(DecodeError::Invalid)
    }

    /// The answer of `replica`, whose clock says `clock`.
    pub(crate) async fn answer(&self, replica: &impl Replicated, clock: Deadline) -> Reply {
        if !self.now.is_near(clock) {
            return Reply::Failed("the client's clock is wrong".to_owned());
        }
        held(
            replica,
            // What the shard does not hold, the answer says it lacks.
            |_keys| true,
            |reply| reply,
            |state| {
                let (kv, keys) = (state.kv(), state.shard().keys());
                Ok(match kv.view(self.at) {
                    Ok(view) => Ok(self.run(kv, Home::new(view, keys, self.read.clone()))?),
                    Err(unreadable) => Err(unreadable),
                })
            },
        )
        .await
    }

    /// What the call comes to on `kv`, whose keys and those the client read
    /// `home` holds.
    fn run<M: Medium>(&self, kv: &KvStateOn<M>, mut home: Home<'_, M>) -> Result<Reply, M::Error>
    where
        M::Error: Send,
    {
        let aborted = |abort| Reply::Applied(Outcome::Aborted(abort));
        let kept = match kv.resolve(&self.call) {
            Ok(kept) => kept,
            Err(abort) => return Ok(aborted(abort)),
        };
        let Some(digest) = kept.digest() else {
            return Ok(aborted(Abort::Uninstalled));
        };
        let ran = match self.call.run(self.now, &mut home, &kept) {
            Ok(Ok(ran)) => ran,
            Ok(Err(abort)) => return Ok(aborted(abort)),
            Err(Stopped::Lacks(missing)) => {
                return Ok(Reply::Rehearsed(Box::new(Rehearsed::Lacks(missing))));
            }
            Err(Stopped::Full) => {
                return Ok(Reply::Failed(format!(
                    "a call across shards reads {MOST_READ} bytes at most"
                )));
            }
            Err(Stopped::Medium(error)) => return Err(error),
        };
        let (reply, writes, asked, strayed) = ran.into_parts();
        Ok(match strayed {
            Some(key) => aborted(Abort::Undeclared(key)),
            None if !asked.is_empty() => aborted(Abort::Unanswerable),
            None => Reply::Rehearsed(Box::new(Rehearsed::Ran(Rehearsal {
                digest,
                reply,
                read: home.read,
                written: writes
                    .ops()
                    .iter()
                    .map(KvOp::key)
                    .map(<[u8]>::to_vec)
                    .collect(),
            }))),
        })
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
    /// It ran to its end.
    Ran(Rehearsal),
}

/// A call run ahead to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rehearsal {
    digest: Digest,
    reply: Interpreted,
    read: Scout,
    written: Vec<Vec<u8>>,
}

impl Rehearsal {
    /// A call of the version of `digest` of its app, that replied `reply`,
    /// read `read` and wrote the keys `written`.
    #[must_use]
    pub const fn new(
        digest: Digest,
        reply: Interpreted,
        read: Scout,
        written: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            digest,
            reply,
            read,
            written,
        }
    }

    /// The keys it wrote, in the order it wrote them.
    #[must_use]
    pub fn written(&self) -> &[Vec<u8>] {
        &self.written
    }

    /// The version of the app that ran, what it replied, and all it read.
    #[must_use]
    pub fn into_parts(self) -> (Digest, Interpreted, Scout) {
        (self.digest, self.reply, self.read)
    }
}

impl Rehearsed {
    /// Appends it, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(REHEARSED);
        match self {
            Self::Lacks(Missing::Key(key)) => {
                out.push(LACKS_KEY);
                put_bytes(out, key)
            }
            Self::Lacks(Missing::Span(span)) => {
                out.push(LACKS_SPAN);
                span.encode(out)
            }
            Self::Ran(rehearsal) => {
                out.push(RAN);
                rehearsal.digest.encode(out);
                let called = Outcome::Called {
                    at: Version::ZERO,
                    reply: rehearsal.reply.clone(),
                };
                called.encode(out)?;
                rehearsal.read.encode(out).map_err(io::Error::other)?;
                put_count(out, rehearsal.written.len())?;
                rehearsal
                    .written
                    .iter()
                    .try_for_each(|key| put_bytes(out, key))
            }
        }
    }

    /// Reads what [`Rehearsed::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            LACKS_KEY => Self::Lacks(Missing::Key(reader.bytes()?.to_vec())),
            LACKS_SPAN => Self::Lacks(Missing::Span(Span::decode(reader)?)),
            RAN => {
                let digest = Digest::decode(reader)?;
                let Outcome::Called { reply, .. } = Outcome::decode(reader)? else {
                    return Err(DecodeError::Invalid);
                };
                let read = Scout::decode(reader)?;
                let mut written = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    written.push(reader.bytes()?.to_vec());
                }
                Self::Ran(Rehearsal::new(digest, reply, read, written))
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

    /// Reads `missing` of the shard, if it holds it, or the part of it from
    /// its first key on that it holds.
    fn fill(&mut self, missing: Missing) -> Result<(), Stopped<M::Error>> {
        match missing {
            Missing::Key(key) if self.keys.contains(&key) => {
                let value = self.view.get(&key).map_err(Stopped::Medium)?;
                let value = value.map(std::borrow::Cow::into_owned);
                self.spend((&key, value.as_deref().unwrap_or_default()))?;
                self.read.read(key, value);
                Ok(())
            }
            Missing::Span(asked) => {
                let Some((own, _rest)) = self.keys.head(&asked) else {
                    return Err(Stopped::Lacks(Missing::Span(asked)));
                };
                let (start, end) = bounds(&own);
                let mut entries = Vec::new();
                for entry in self.view.range(start, end) {
                    let (key, value) = entry.map_err(Stopped::Medium)?;
                    self.spend((&key, &value))?;
                    entries.push((key.into_owned(), value.into_owned()));
                }
                self.read.scanned(&own, entries);
                Ok(())
            }
            missing @ Missing::Key(_) => Err(Stopped::Lacks(missing)),
        }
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
        let mut filled = None;
        loop {
            match ask(&mut self.read) {
                Ok(found) => return Ok(found),
                // Asked for again, it is not to be had here.
                Err(missing) if filled.as_ref() == Some(&missing) => {
                    return Err(Stopped::Lacks(missing));
                }
                Err(missing) => {
                    self.fill(missing.clone())?;
                    filled = Some(missing);
                }
            }
        }
    }
}

impl<M: Medium> Holding for Home<'_, M> {
    type Error = Stopped<M::Error>;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Self::Error> {
        self.answered(|read| read.held(key))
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
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{
        Abort, Call, Command, Deadline, Delivery, Digest, End, Holding as _, Interpreted,
        MessageId, Missing, Outcome, Scout, Span, Version, WriteBatch,
    };

    use super::{Home, MOST_READ, Rehearsal, Rehearse, Rehearsed};
    use crate::fixture::call;
    use crate::remote::Reply;
    use crate::remote::tests::{Fake, NOW, applied, with_app};

    /// The shard of the keys before `app/shop/m`, with the app, and `a` at
    /// 1.
    fn home() -> Fake {
        let start = Span::new("", End::Before(b"app/shop/m".to_vec())).unwrap();
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::new(5), start, Epoch::new(1));
        let replica = Fake::of(shard, Route::Here);
        let put = Command::Kv(WriteBatch::new().put("app/shop/a", "1"));
        assert!(matches!(replica.apply(put), Outcome::Committed(_)));
        with_app(replica, b"shop")
    }

    /// What the app's procedure `name` with `args` comes to, run ahead on
    /// `replica` at its newest version, where other shards hold `read`.
    fn rehearsed(replica: &Fake, (name, args): (&str, &[&str]), read: Scout) -> Reply {
        let when = (applied(replica), Deadline::new(NOW));
        asked(
            replica,
            &Rehearse::new(when, call(name, args), read).unwrap(),
        )
    }

    fn asked(replica: &Fake, rehearse: &Rehearse) -> Reply {
        let answer = rehearse.answer(replica, Deadline::new(NOW));
        answer.now_or_never().unwrap()
    }

    fn lacks(missing: Missing) -> Reply {
        Reply::Rehearsed(Box::new(Rehearsed::Lacks(missing)))
    }

    fn ran(reply: &str, read: Scout, written: &[&str]) -> Reply {
        let written = written.iter().map(|key| key.as_bytes().to_vec()).collect();
        let reply = Interpreted::Replied(reply.as_bytes().to_vec());
        let ran = Rehearsal::new(Digest::component(b"shop"), reply, read, written);
        Reply::Rehearsed(Box::new(Rehearsed::Ran(ran)))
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
            ran("1", read, &["app/shop/z"])
        );
        let back = ("copy", ["app/shop/z", "app/shop/a"].as_slice());
        assert_eq!(
            rehearsed(&replica, back, Scout::default()),
            lacks(Missing::Key(b"app/shop/z".to_vec())),
            "another shard's key"
        );
        let mut others = Scout::default();
        others.read(b"app/shop/z".to_vec(), Some(b"26".to_vec()));
        assert_eq!(
            rehearsed(&replica, back, others.clone()),
            ran("26", others, &["app/shop/a"])
        );
        assert_eq!(applied(&replica), before, "nothing is written");
    }

    #[test]
    fn a_span_past_the_shard_is_read_up_to_its_end() {
        let replica = home();
        let past = Span::new("app/shop/m", End::past_prefix(b"app/shop/")).unwrap();
        assert_eq!(
            rehearsed(&replica, ("all", &[]), Scout::default()),
            lacks(Missing::Span(past.clone())),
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
            ran("126", read, &[])
        );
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
    fn a_call_run_ahead_asks_for_nothing_and_strays_nowhere() {
        let replica = home();
        let aborted = |abort| Reply::Applied(Outcome::Aborted(abort));
        let stray = ("put", ["elsewhere"].as_slice());
        assert_eq!(
            rehearsed(&replica, stray, Scout::default()),
            aborted(Abort::Undeclared(b"elsewhere".to_vec()))
        );
        assert_eq!(
            rehearsed(&replica, ("say", &[]), Scout::default()),
            aborted(Abort::Unanswerable),
            "it published"
        );
        let bare = Fake::of(replica_shard(), Route::Here);
        assert_eq!(
            rehearsed(&bare, stray, Scout::default()),
            aborted(Abort::Uninstalled)
        );
    }

    fn replica_shard() -> Shard {
        Shard::whole(NamespaceId::DEFAULT, ShardId::new(5))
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

    #[test]
    fn a_call_run_ahead_is_told_the_moment_its_client_names_near_the_clock() {
        let replica = home();
        let at = applied(&replica);
        let at_moment = |now| {
            let get = call("get", &["app/shop/a"]);
            let when = (at, Deadline::new(now));
            asked(
                &replica,
                &Rehearse::new(when, get, Scout::default()).unwrap(),
            )
        };
        let mut read = Scout::default();
        read.read(b"app/shop/a".to_vec(), Some(b"1".to_vec()));
        assert_eq!(
            at_moment(NOW + 9),
            ran(&format!("1@{}", NOW + 9), read, &[])
        );
        assert!(matches!(at_moment(0), Reply::Failed(why) if why.contains("clock")));
        let ahead = (Version::new(at.get() + 1), Deadline::new(NOW));
        let early = Rehearse::new(ahead, call("all", &[]), Scout::default()).unwrap();
        assert!(matches!(
            asked(&replica, &early),
            Reply::Refused(Abort::Unreadable(_))
        ));
    }

    #[test]
    fn only_an_app_s_call_that_no_shard_delivered_runs_ahead() {
        let runs = |call: Call| {
            let when = (Version::new(1), Deadline::new(1));
            Rehearse::new(when, call, Scout::default()).is_some()
        };
        assert!(runs(call("put", &["a"])));
        assert!(!runs(call("put", &["a"]).with_body(b"x".to_vec())));
        let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::new(9));
        assert!(!runs(call("put", &["a"]).delivering(delivery)));
        let digest = Digest::component(b"x");
        assert!(!runs(Call::procedure(
            digest,
            b"put".to_vec(),
            Vec::new(),
            Vec::new()
        )));
    }
}
