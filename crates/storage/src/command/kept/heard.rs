//! What a shard keeps of the daemons that called its apps: what answers a
//! call that is made again.
//!
//! For each daemon it is the latest turn the shard heard of, and the replies
//! to the calls of that turn. A later turn makes room for itself: no turn
//! before it starts over. No clock decides anything, so a daemon may be away
//! for any time (`specs/calls` checks this).

use std::collections::BTreeSet;
use std::collections::btree_map::{BTreeMap, Entry};
use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};

use crate::command::install::AppName;
use crate::command::outcall::caller::DaemonName;
use crate::command::outcall::daemon::{DaemonCall, DaemonTurn, Place, Served};
use crate::outcome::{Abort, Interpreted};
use crate::span::{End, Span};
use crate::version::Version;

/// How many bytes of replies to the calls of one turn a shard keeps before
/// it runs no more calls of that turn.
const MOST: usize = 16 << 20;

/// The daemons a shard heard of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    /// Shared, as a copy of the shard changes few of them.
    daemons: BTreeMap<DaemonName, Arc<Latest>>,
}

/// What a shard keeps of one daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Latest {
    turn: DaemonTurn,
    replies: BTreeMap<Place, Arc<Reply>>,
    /// Every app it called here, in whatever turn: a shard that takes keys
    /// of one of them has to know what this one does.
    apps: BTreeSet<AppName>,
}

/// What a call replied, and the version it applied at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reply {
    at: Version,
    reply: Interpreted,
}

impl Latest {
    /// `turn`, of which it heard nothing yet.
    const fn new(turn: DaemonTurn) -> Self {
        Self {
            turn,
            replies: BTreeMap::new(),
            apps: BTreeSet::new(),
        }
    }

    /// Whether it keeps as many bytes of replies as it may.
    fn is_full(&self) -> bool {
        let sizes = self.replies.values().map(|kept| kept.reply.bytes().len());
        sizes.fold(0, usize::saturating_add) >= MOST
    }

    /// Goes on to `turn` if that is later: whether it is there then.
    fn reaches(&mut self, turn: DaemonTurn) -> bool {
        if self.turn < turn {
            self.turn = turn;
            self.replies.clear();
        }
        self.turn == turn
    }

    /// Keeps what `other` does too, of the later turn of the two.
    fn join(&mut self, other: &Self) {
        self.apps.extend(other.apps.iter().cloned());
        if self.reaches(other.turn) {
            for (place, kept) in &other.replies {
                let _mine = self
                    .replies
                    .entry(*place)
                    .or_insert_with(|| Arc::clone(kept));
            }
        }
    }
}

impl Heard {
    /// Whether to run `call`: `None` when it is to run, or the version and
    /// reply of the call it is again.
    ///
    /// # Errors
    ///
    /// [`Abort::Unrecalled`] when it is of a turn before the latest, and
    /// [`Abort::Overcalled`] when the shard keeps as much of its turn as it
    /// may.
    pub(crate) fn admit(&self, call: &DaemonCall) -> Result<Option<(Version, Interpreted)>, Abort> {
        let Some(latest) = self.daemons.get(call.daemon()) else {
            return Ok(None);
        };
        if call.turn() < latest.turn {
            return Err(Abort::Unrecalled);
        }
        if let Some(reply) = self.recall(call) {
            return Ok(Some(reply));
        }
        if call.turn() == latest.turn && latest.is_full() {
            return Err(Abort::Overcalled);
        }
        Ok(None)
    }

    /// The version and reply of the call that `call` is again, if the shard
    /// keeps it.
    pub(crate) fn recall(&self, call: &DaemonCall) -> Option<(Version, Interpreted)> {
        let latest = self.daemons.get(call.daemon())?;
        let latest = Some(latest).filter(|latest| latest.turn == call.turn())?;
        let kept = latest.replies.get(call.place())?;
        Some((kept.at, kept.reply.clone()))
    }

    /// Notes that a call applied at `at`, as `served` says. One of a turn
    /// that is over by then is not made again: nothing of it is kept.
    pub(crate) fn served(&mut self, served: Served, at: Version) {
        let (call, app, reply) = served.into_parts();
        let new = || Arc::new(Latest::new(call.turn()));
        let latest = self.daemons.entry(call.daemon().clone());
        let latest = Arc::make_mut(latest.or_insert_with(new));
        let _new = latest.apps.insert(app);
        if latest.reaches(call.turn()) {
            let kept = Arc::new(Reply { at, reply });
            let _none = latest.replies.insert(*call.place(), kept);
        }
    }

    /// Whether a daemon called an app some of whose keys are in `span`: what
    /// is kept of it has to go where they go.
    pub(crate) fn is_of(&self, span: &Span) -> bool {
        let mut apps = self.daemons.values().flat_map(|latest| &latest.apps);
        apps.any(|app| {
            let area = app.area();
            let past = End::past_prefix(&area);
            Span::new(area, past).is_some_and(|area| area.overlaps(span))
        })
    }

    /// Keeps what `other`, of another shard, does too.
    pub(crate) fn join(&mut self, other: &Self) {
        for (daemon, theirs) in &other.daemons {
            match self.daemons.entry(daemon.clone()) {
                Entry::Vacant(new) => {
                    let _theirs = new.insert(Arc::clone(theirs));
                }
                Entry::Occupied(mut mine) => Arc::make_mut(mine.get_mut()).join(theirs),
            }
        }
    }

    /// Appends `count u32 | (daemon | turn | count u32 | app* | count u32 |
    /// (place [32] | at u64 | reply)*)*`, all in order, each as its own
    /// `encode` writes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.daemons.len())?;
        for (daemon, latest) in &self.daemons {
            daemon.encode(out).map_err(io::Error::other)?;
            latest.turn.encode(out);
            put_count(out, latest.apps.len())?;
            for app in &latest.apps {
                app.encode(out).map_err(io::Error::other)?;
            }
            put_count(out, latest.replies.len())?;
            for (place, kept) in &latest.replies {
                out.extend_from_slice(place);
                out.extend_from_slice(&kept.at.get().to_le_bytes());
                kept.reply.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Heard::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when anything is out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut daemons = BTreeMap::<DaemonName, _>::new();
        for _ in 0..reader.read::<u32>()? {
            let daemon = DaemonName::decode(reader)?;
            let mut latest = Latest::new(DaemonTurn::decode(reader)?);
            for _ in 0..reader.read::<u32>()? {
                let app = AppName::decode(reader)?;
                in_order(latest.apps.last(), &app)?;
                let _new = latest.apps.insert(app);
            }
            for _ in 0..reader.read::<u32>()? {
                let place: Place = reader.read()?;
                in_order(latest.replies.keys().next_back(), &place)?;
                let at = Version::new(reader.read()?);
                let reply = Interpreted::decode(reader)?;
                let _new = latest.replies.insert(place, Arc::new(Reply { at, reply }));
            }
            in_order(daemons.keys().next_back(), &daemon)?;
            let _new = daemons.insert(daemon, Arc::new(latest));
        }
        Ok(Self { daemons })
    }
}

/// Appends `count` as a `u32`.
fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

/// Whether `next` comes after `last`, if there is one.
fn in_order<T: Ord>(last: Option<&T>, next: &T) -> Result<(), DecodeError> {
    if last.is_none_or(|last| last < next) {
        Ok(())
    } else {
        Err(DecodeError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Heard;
    use crate::command::outcall::daemon::{DaemonCall, DaemonTurn, Served};
    use crate::outcome::{Abort, Interpreted};
    use crate::span::{End, Span};
    use crate::version::Version;

    fn call(daemon: &str, (birth, position, since): (u64, u64, u64), place: u8) -> DaemonCall {
        let turn = DaemonTurn::new(birth, position, since);
        DaemonCall::new(daemon.parse().unwrap(), turn, [place; 32])
    }

    fn served(heard: &mut Heard, call: &DaemonCall, at: u64) -> (Version, Interpreted) {
        let reply = Interpreted::Replied(at.to_string().into_bytes());
        let app = "shop".parse().unwrap();
        let ran = Served::new(call.clone(), app, reply.clone());
        heard.served(ran, Version::new(at));
        (Version::new(at), reply)
    }

    fn encoded(heard: &Heard) -> Vec<u8> {
        let mut out = Vec::new();
        heard.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Heard, DecodeError> {
        Heard::decode(&mut Reader::new(bytes))
    }

    #[test]
    fn a_call_runs_once_until_a_later_turn_of_its_daemon() {
        let mut heard = Heard::default();
        let first = call("bot", (1, 5, 2), 1);
        assert_eq!(heard.admit(&first), Ok(None));
        let reply = served(&mut heard, &first, 7);
        assert_eq!(heard.admit(&first), Ok(Some(reply.clone())), "again");
        let beside = call("bot", (1, 5, 2), 2);
        assert_eq!(heard.admit(&beside), Ok(None), "another of the turn");
        let other = call("other", (1, 1, 1), 1);
        drop(served(&mut heard, &other, 8));
        assert_eq!(heard.admit(&first), Ok(Some(reply)), "another daemon");

        // The position alone tells no turn: another event may take it.
        for later in [(1, 5, 3), (1, 6, 3), (2, 1, 1)] {
            let later = call("bot", later, 1);
            assert_eq!(heard.admit(&later), Ok(None));
            let newer = served(&mut heard, &later, 9);
            assert_eq!(heard.admit(&later), Ok(Some(newer)));
            assert_eq!(heard.admit(&first), Err(Abort::Unrecalled));
            assert_eq!(heard.recall(&first), None);
        }

        // It was prepared before the later turn, and commits only now.
        let kept = heard.clone();
        drop(served(&mut heard, &first, 10));
        assert_eq!(heard, kept);
    }

    #[test]
    fn halves_that_join_know_what_both_did() {
        let mut whole = Heard::default();
        let (one, two) = (call("bot", (1, 5, 2), 1), call("bot", (1, 5, 2), 2));
        let first = served(&mut whole, &one, 1);
        let mut half = whole.clone();
        let second = served(&mut half, &two, 2);
        for (mut to, from) in [(whole.clone(), &half), (half.clone(), &whole)] {
            to.join(from);
            assert_eq!(to.admit(&one), Ok(Some(first.clone())));
            assert_eq!(to.admit(&two), Ok(Some(second.clone())));
        }
        let later = call("bot", (1, 6, 2), 1);
        let third = served(&mut half, &later, 3);
        for (mut to, from) in [(whole.clone(), &half), (half.clone(), &whole)] {
            to.join(from);
            assert_eq!(to.admit(&later), Ok(Some(third.clone())));
            assert_eq!(to.admit(&one), Err(Abort::Unrecalled));
        }
        let mut none = Heard::default();
        none.join(&half);
        assert_eq!(none, half);
    }

    //= docs/daemons.md#calling-an-app
    //# The replies of the calls that write may take 16 MiB for one message.
    #[test]
    fn a_turn_has_its_bytes() {
        let mut heard = Heard::default();
        let one = call("bot", (1, 1, 1), 1);
        let large = |bytes| Interpreted::Replied(vec![0; bytes]);
        let app = || "shop".parse().unwrap();
        let ran = Served::new(one, app(), large((16 << 20) - 1));
        heard.served(ran, Version::new(1));
        let two = call("bot", (1, 1, 1), 2);
        assert_eq!(heard.admit(&two), Ok(None));
        heard.served(Served::new(two.clone(), app(), large(1)), Version::new(2));
        let three = call("bot", (1, 1, 1), 3);
        assert_eq!(heard.admit(&three), Err(Abort::Overcalled));
        assert!(
            matches!(heard.admit(&two), Ok(Some(_))),
            "kept all the same"
        );
        assert_eq!(heard.admit(&call("bot", (1, 2, 1), 3)), Ok(None));
    }

    #[test]
    fn it_goes_with_the_keys_of_the_apps_called() {
        let mut heard = Heard::default();
        let span = |from: &str, to: &str| Span::new(from, End::Before(to.into())).unwrap();
        assert!(!heard.is_of(&span("app/shop/a", "app/shop/b")));
        drop(served(&mut heard, &call("bot", (1, 1, 1), 1), 1));
        assert!(heard.is_of(&span("app/shop/a", "app/shop/b")));
        assert!(!heard.is_of(&span("app/shoq/", "z")));
        assert!(!heard.is_of(&span("a", "app/shop/")));
    }

    #[test]
    fn it_round_trips_in_order_only() {
        let mut heard = Heard::default();
        assert_eq!(decoded(&encoded(&heard)), Ok(heard.clone()));
        for (daemon, place) in [("a", 1), ("b", 1), ("b", 2)] {
            drop(served(&mut heard, &call(daemon, (1, 2, 3), place), 4));
        }
        drop(served(&mut heard, &call("c", (1, 2, 3), 1), 4));
        assert_eq!(decoded(&encoded(&heard)), Ok(heard.clone()));

        let mut one = Heard::default();
        drop(served(&mut one, &call("a", (1, 2, 3), 1), 4));
        let out = encoded(&one);
        let entry = &out[4..];
        let twice = [&2_u32.to_le_bytes(), entry, entry].concat();
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid));
    }
}
