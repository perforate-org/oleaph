//! Which calls of daemons the apps of an area ran, which keys of the area say.
//!
//! What a shard's own apps ran, the shard remembers ([`Heard`]). For an area it
//! holds nothing but keys: one for each daemon, which says the latest turn it
//! called in, and one for each call of that turn, with what it replied. A later
//! turn makes room for itself, and no clock decides anything, so the keys go
//! where the area goes and answer a call that is made again there.
//!
//! ```text
//! app.heard/<daemon>\0          turn | bytes u64
//! app.heard/<daemon>\0<place>   reply
//! ```
//!
//! [`Heard`]: crate::command::outcall::heard::Heard

use oleaph_codec::{DecodeError, Reader};

use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
use crate::command::txn::WriteBatch;
use crate::group;
use crate::outcome::{Abort, Interpreted};
use crate::span::{End, Prefix};

/// How many bytes of replies to the calls of one turn an area keeps before it
/// runs no more calls of that turn: they are among what it may store.
const MOST: u64 = 1 << 20;

/// The least that a reply counts for, so that a later turn has few to remove.
const LEAST: u64 = 1 << 10;

/// What ends the name of a daemon, which holds none.
const END: u8 = 0;

/// What an area says of one daemon: its latest turn, and how much is kept of
/// that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Latest {
    turn: DaemonTurn,
    bytes: u64,
}

impl Latest {
    fn encode(self) -> Vec<u8> {
        let mut out = Vec::new();
        self.turn.encode(&mut out);
        out.extend_from_slice(&self.bytes.to_le_bytes());
        out
    }

    /// Reads what [`Latest::encode`] wrote, as nothing else.
    ///
    /// # Errors
    ///
    /// When it is garbled.
    pub(crate) fn decode(held: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(held);
        let latest = Self {
            turn: DaemonTurn::decode(&mut reader)?,
            bytes: reader.read()?,
        };
        reader.finish()?;
        Ok(latest)
    }
}

/// The daemons that called the apps of an area.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Turns<'a>(&'a Prefix);

impl<'a> Turns<'a> {
    /// Those of `area`.
    pub(crate) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// The key of the latest turn of the daemon that makes `call`.
    pub(crate) fn latest(self, call: &DaemonCall) -> Vec<u8> {
        let name = call.daemon().to_string();
        self.0
            .key(&[group::HEARD, name.as_bytes(), &[END]].concat())
    }

    /// The key of the reply to `call`.
    pub(crate) fn reply(self, call: &DaemonCall) -> Vec<u8> {
        let mut key = self.latest(call);
        key.extend_from_slice(call.place());
        key
    }

    /// Where the replies to the daemon that makes `call` lie.
    pub(crate) fn replies(self, call: &DaemonCall) -> (Vec<u8>, End) {
        let latest = self.latest(call);
        let end = End::past_prefix(&latest);
        // Right after the key of the turn.
        ([latest, vec![0]].concat(), end)
    }

    /// Whether to run `call`, when the area says `latest` of its daemon, and
    /// `held` is under its own key: `None` when it is to run, or the reply of
    /// the call that it is again.
    ///
    /// # Errors
    ///
    /// As [`Heard::admit`](crate::command::outcall::heard::Heard::admit) says.
    pub(crate) fn admit(
        call: &DaemonCall,
        latest: Option<&[u8]>,
        held: Option<&[u8]>,
    ) -> Result<Option<Interpreted>, Abort> {
        let Some(latest) = latest else {
            return Ok(None);
        };
        let latest = Latest::decode(latest).map_err(|_garbled| Abort::Unrecalled)?;
        if call.turn() < latest.turn {
            return Err(Abort::Unrecalled);
        }
        if call.turn() > latest.turn {
            return Ok(None);
        }
        if let Some(reply) = held {
            let reply = Interpreted::decode(&mut Reader::new(reply));
            return reply.map(Some).map_err(|_garbled| Abort::Unrecalled);
        }
        if latest.bytes >= MOST {
            return Err(Abort::Overcalled);
        }
        Ok(None)
    }

    /// Whether what is kept of the daemon that makes `call` is of a turn
    /// before that of `call`, when the area says `latest` of it.
    pub(crate) fn is_over(call: &DaemonCall, latest: Option<&[u8]>) -> bool {
        let latest = latest.and_then(|latest| Latest::decode(latest).ok());
        latest.is_some_and(|latest| latest.turn < call.turn())
    }

    /// `writes`, and that `call`, which makes them, replied `reply`, when the
    /// area said `latest` of its daemon, and kept the replies `over` of a turn
    /// that is over.
    ///
    /// # Errors
    ///
    /// [`Abort::Full`] when the reply is too long to write down.
    pub(crate) fn note(
        self,
        writes: WriteBatch,
        (call, reply): (&DaemonCall, &Interpreted),
        (latest, over): (Option<&[u8]>, Vec<Vec<u8>>),
    ) -> Result<WriteBatch, Abort> {
        let mut kept = Vec::new();
        reply.encode(&mut kept).map_err(|_| Abort::Full)?;
        let said = latest.and_then(|latest| Latest::decode(latest).ok());
        let so_far = said.filter(|own| own.turn == call.turn());
        let bytes = u64::try_from(kept.len()).unwrap_or(u64::MAX).max(LEAST);
        let now = Latest {
            turn: call.turn(),
            bytes: so_far.map_or(0, |one| one.bytes).saturating_add(bytes),
        };
        let own = self.reply(call);
        let over = over.into_iter().filter(|key| *key != own);
        let writes = over.fold(writes, WriteBatch::delete);
        Ok(writes.put(self.latest(call), now.encode()).put(own, kept))
    }
}

#[cfg(test)]
mod tests {
    use super::{Latest, MOST, Turns};
    use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
    use crate::command::txn::{KvOp, WriteBatch};
    use crate::outcome::{Abort, Interpreted};
    use crate::span::Prefix;

    fn call(position: u64, place: u8) -> DaemonCall {
        let turn = DaemonTurn::new(1, position, 0);
        DaemonCall::new("bot".parse().unwrap(), turn, [place; 32])
    }

    fn said(batch: &WriteBatch, asked: &[u8]) -> Option<Vec<u8>> {
        batch.ops().iter().find_map(|op| match op {
            KvOp::Put { key, value, .. } if key == asked => Some(value.clone()),
            KvOp::Put { .. } | KvOp::Delete { .. } => None,
        })
    }

    #[test]
    fn a_call_runs_once_until_a_later_turn_makes_room() {
        let area = Prefix::new(b"shop/");
        let turns = Turns::of(&area);
        let (first, second) = (call(3, 1), call(3, 2));
        let reply = Interpreted::Replied(b"done".to_vec());
        assert_eq!(Turns::admit(&first, None, None), Ok(None));
        let noted = turns.note(WriteBatch::new(), (&first, &reply), (None, Vec::new()));
        let noted = noted.unwrap();
        let latest = said(&noted, &turns.latest(&first));
        let held = said(&noted, &turns.reply(&first));
        let admits = |call: &DaemonCall| {
            let own = held.as_deref().filter(|_| *call == first);
            Turns::admit(call, latest.as_deref(), own)
        };
        assert_eq!(admits(&first), Ok(Some(reply.clone())), "again");
        assert_eq!(admits(&second), Ok(None), "another of the turn");
        assert_eq!(admits(&call(2, 1)), Err(Abort::Unrecalled), "one before");
        assert_eq!(admits(&call(4, 1)), Ok(None), "one after");
        let is_over = |call| Turns::is_over(&call, latest.as_deref());
        assert_eq!(
            [2, 3, 4].map(|at| is_over(call(at, 1))),
            [false, false, true]
        );
        assert!(!Turns::is_over(&first, None), "none before");

        let over = vec![turns.reply(&first), turns.reply(&second)];
        let next = call(4, 1);
        let later = turns.note(
            WriteBatch::new(),
            (&next, &reply),
            (latest.as_deref(), over),
        );
        let later = later.unwrap();
        let gone = later.ops().iter().filter_map(|op| match op {
            KvOp::Delete { key } => Some(key.clone()),
            KvOp::Put { .. } => None,
        });
        assert_eq!(gone.collect::<Vec<_>>(), [turns.reply(&second)]);
        let started = Latest::decode(&said(&later, &turns.latest(&next)).unwrap()).unwrap();
        assert_eq!((started.turn, started.bytes), (next.turn(), 1 << 10));
    }

    //= docs/shared-shards.md#run-apps
    //# The replies to the message that a daemon works on count as stored, and may take 1 MiB, not the
    //# 16 MiB of elsewhere.
    #[test]
    fn a_turn_that_keeps_as_much_as_it_may_makes_no_more_calls() {
        let turn = call(3, 1).turn();
        let kept = |bytes| Latest { turn, bytes }.encode();
        let admits = |bytes| Turns::admit(&call(3, 2), Some(&kept(bytes)), None);
        assert_eq!(admits(MOST - 1), Ok(None));
        assert_eq!(admits(MOST), Err(Abort::Overcalled));
        assert_eq!(Turns::admit(&call(4, 2), Some(&kept(MOST)), None), Ok(None));
        let garbled = Turns::admit(&call(3, 2), Some(b"what"), None);
        assert_eq!(garbled, Err(Abort::Unrecalled));
    }

    #[test]
    fn what_a_turn_keeps_adds_up() {
        let area = Prefix::new(b"shop/");
        let turns = Turns::of(&area);
        let mut latest: Option<Vec<u8>> = None;
        for (place, bytes) in [(1, 5_000), (2, 1)] {
            let made = call(3, place);
            let reply = Interpreted::Replied(vec![0; bytes]);
            let noted = turns.note(
                WriteBatch::new(),
                (&made, &reply),
                (latest.as_deref(), Vec::new()),
            );
            latest = said(&noted.unwrap(), &turns.latest(&made));
        }
        let kept = Latest::decode(&latest.unwrap()).unwrap();
        assert!((6_024..6_060).contains(&kept.bytes), "{kept:?}");
    }

    #[test]
    fn the_replies_to_a_daemon_lie_together_past_its_turn() {
        let area = Prefix::new(b"shop/");
        let turns = Turns::of(&area);
        let (start, end) = turns.replies(&call(1, 0));
        let holds = |key: &[u8]| {
            let span = crate::span::Span::new(start.clone(), end.clone());
            span.is_some_and(|span| span.contains(key))
        };
        assert!(holds(&turns.reply(&call(1, 0))) && holds(&turns.reply(&call(1, 0xFF))));
        assert!(!holds(&turns.latest(&call(1, 0))));
        let other = DaemonCall::new("bot2".parse().unwrap(), call(1, 0).turn(), [0; 32]);
        assert!(!holds(&turns.reply(&other)));
    }
}
