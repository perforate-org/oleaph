//! How a shard hands on part of its keys, as a split says, and what one
//! shard starts from when it goes on from the shards of a space, each as it
//! was at one moment.
//!
//! Splits and handovers put the space's keys in several shards, each
//! with a committee that certified its part alone. The shard that goes on
//! from them holds every key: it splits again when it has to, as any does.
//! Whoever makes it of the same ledgers makes the same.

use std::io;

use oleaph_shard::{FieldedShard, ShardId, Split, Unjoined, Unsplit, settle};
use oleaph_storage::{Fielded, PagedError, Span, Spans};

use super::super::rules::apps::Apps;
use super::super::terms::Terms;
use super::Ledger;
use super::Parted;
use crate::checkpoint::Height;
use crate::rejection::{Fault, Faulty as _, Undone};
use crate::replica::certified::Touched;
use crate::replica::listing::Unlisted;

/// Splits `state` as `split` says, if its span is in the split's epoch,
/// with the leaves it changes in `touched`, and returns the keys it hands
/// on; a split made already, or not of this shard, changes nothing.
pub(super) fn part(
    state: &mut FieldedShard,
    touched: &mut Touched,
    split: &Split,
) -> Result<Option<FieldedShard>, Undone<Unlisted>> {
    match state.split(split, Fielded::default()).faulty()? {
        Ok((_halves, right)) => {
            touched.parted(split.at());
            // The partitions the right half took are gone from this one.
            for vgp in right.graph().held() {
                touched.partition(vgp);
            }
            Ok(Some(right))
        }
        Err(Unsplit::Locked) => Err(Unlisted::Locked.into()),
        Err(Unsplit::Misfit(_) | _) => Ok(None),
    }
}

/// Why no shard goes on from some others.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unwhole {
    /// None of them holds some keys of the space.
    #[error("no shard holds the keys {0}")]
    Missing(Spans),
    /// A shard was at work before the one its keys come from gave them
    /// away: their clocks were too far apart then.
    #[error("{0} was at work before the shard it split from had split: ask for a moment later")]
    Early(ShardId),
    /// Two of them do not go together.
    #[error(transparent)]
    Unjoined(#[from] Unjoined<PagedError>),
    /// A key cannot be read or kept.
    #[error(transparent)]
    Fault(#[from] Fault),
}

impl From<Unwhole> for io::Error {
    fn from(unwhole: Unwhole) -> Self {
        Self::other(unwhole)
    }
}

/// What another shard starts from when it goes on from `ledgers`, the shards of
/// one space as of one moment, on terms of its own.
///
/// A shard of no height yet whose keys another still holds is left out: the
/// split that makes it came after.
///
/// A transaction across them is decided as any of them decided it. What none
/// decided is aborted, since the others it is part of may never tell the new
/// shard what came of it; and so is each import, which only staged keys.
///
/// # Errors
///
/// When they do not hold every key of the space, or one cannot be read or
/// kept.
pub fn reunite(ledgers: impl IntoIterator<Item = Ledger>) -> Result<Parted, Unwhole> {
    let mut parts: Vec<_> = ledgers.into_iter().map(Ledger::into_part).collect();
    // The epoch of a shard a split makes is past that of the one it splits
    // before: that one comes first.
    parts.sort_by_key(|(_, state, _)| (state.shard().epoch(), state.shard().id()));
    settle(
        &mut parts
            .iter_mut()
            .map(|(_, state, _)| state)
            .collect::<Vec<_>>(),
    )
    .map_err(Fault::from)?;
    let mut reunion = Reunion {
        held: Spans::EMPTY,
        whole: None,
    };
    for part in parts {
        reunion.take(part)?;
    }
    reunion.finish()
}

/// Shards on their way into one.
#[derive(Debug)]
struct Reunion {
    /// The keys of those taken in.
    held: Spans,
    whole: Option<(FieldedShard, Apps)>,
}

impl Reunion {
    /// Takes in the shard of `state` and `apps`, which reached `height`.
    fn take(
        &mut self,
        (height, mut state, apps): (Height, FieldedShard, Apps),
    ) -> Result<(), Unwhole> {
        let shard = state.shard();
        if !shard.keys().within(&self.held).is_empty() {
            return match height {
                Height::ZERO => Ok(()),
                _ => Err(Unwhole::Early(shard.id())),
            };
        }
        shard.keys().iter().for_each(|span| self.held.insert(&span));
        state.abandon().map_err(Fault::from)?;
        if let Some((joined, kept)) = &mut self.whole {
            joined.join(&state)?;
            kept.join(&apps);
        } else {
            self.whole = Some((state, apps.split_off()));
        }
        Ok(())
    }

    /// What the one shard starts from.
    fn finish(self) -> Result<Parted, Unwhole> {
        let missing = Spans::from(Span::FULL).without(&self.held);
        match self.whole {
            Some((state, apps)) if missing.is_empty() => {
                Ok(Parted::new(state, Terms::first()).with(apps))
            }
            Some(_) | None => Err(Unwhole::Missing(missing)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Shard, ShardId, ShardState, Split};
    use oleaph_storage::{
        Command, Deadline, Decide, Decision, Draft, End, KvState, Memory, Prepare, Primary,
        SpaceId, Span, Spans, Sure as _, TxnId, Version, WriteBatch,
    };

    use super::{Parted, Unwhole, reunite};
    use crate::fixture::{Tick, vouchers};
    use crate::replica::Ledger;
    use crate::replica::terms::{Setting, Terms};

    /// The terms of a shard that goes on from others.
    fn proving() -> Terms {
        Terms::first().with(Setting::Prove)
    }

    fn apply(state: &mut ShardState, command: Command) {
        let next = Version::new(state.kv().version().get().saturating_add(1));
        let _applied = state.apply(next, command);
    }

    fn put(state: &mut ShardState, key: &str, value: &str) {
        apply(state, Command::Kv(WriteBatch::new().put(key, value)));
    }

    /// `state` split before `at`: the new shard, `right`.
    fn split(state: &mut ShardState, at: &str, right: u64) -> ShardState {
        let split = Split::new(at, ShardId::new(right), state.shard().epoch());
        state.split(&split, Memory::default()).sure().unwrap().1
    }

    /// The ledger of `state` once its committee decided a height.
    fn at_work(state: ShardState) -> Ledger {
        let mut ledger = Ledger::new(state);
        let _none = ledger.apply(&Tick::untimed(Vec::new()), &vouchers());
        ledger
    }

    fn value(parted: &Parted, key: &str) -> Option<String> {
        let value = parted.kv().get(key.as_bytes()).unwrap()?;
        Some(String::from_utf8(value.into_owned()).unwrap())
    }

    #[test]
    fn a_shard_goes_on_from_those_that_held_its_keys() {
        let mut low = ShardState::new(
            Shard::whole(SpaceId::DEFAULT, ShardId::new(40)),
            KvState::default(),
        );
        put(&mut low, "a", "1");
        put(&mut low, "z", "1");
        // The id of a new shard may be before that of the one it split from.
        let mut high = split(&mut low, "m", 3);
        put(&mut low, "b", "2");
        put(&mut high, "z", "2");
        let prepare = |state: &mut ShardState, id, key: &str| {
            let mut draft = Draft::new(state.kv().version());
            draft.put(key, "both");
            let primary = Primary::new(SpaceId::DEFAULT, "a");
            let part = draft.into_part(SpaceId::DEFAULT);
            let prepare = Prepare::alone(TxnId::new(id), primary, Deadline::ZERO, part);
            apply(state, Command::Prepare(prepare.unwrap()));
        };
        for id in [1, 2] {
            prepare(&mut low, id, &format!("c{id}"));
            prepare(&mut high, id, &format!("x{id}"));
        }
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let commit = Decision::Commit(Deadline::ZERO);
        let decide = Decide::new(TxnId::new(1), primary, Deadline::ZERO, commit);
        apply(&mut low, Command::Decide(decide));
        let ledgers = || [high.clone(), low.clone()].map(at_work);
        let parted = reunite(ledgers()).unwrap();
        let whole = Shard::whole(SpaceId::DEFAULT, ShardId::new(50));
        assert!(parted.clone().renamed(whole, proving()).is_some());
        for (key, wanted) in [
            ("a", Some("1")),
            ("b", Some("2")),
            ("c1", Some("both")),
            ("x1", Some("both")),
            ("c2", None),
            ("x2", None),
            ("z", Some("2")),
        ] {
            assert_eq!(value(&parted, key).as_deref(), wanted, "{key}");
        }
        assert_eq!(parted.kv().pending().count(), 0);
        let mut other_way = ledgers();
        other_way.reverse();
        assert_eq!(reunite(other_way).unwrap(), parted, "any order");

        let [only_high, _] = ledgers();
        assert!(matches!(reunite([only_high]), Err(Unwhole::Missing(_))));
    }

    #[test]
    fn a_shard_that_had_not_split_by_then_holds_its_keys_itself() {
        let mut low = ShardState::default();
        put(&mut low, "z", "1");
        let before = low.clone();
        let high = split(&mut low, "m", 3);
        let born = Ledger::new(high.clone());
        let parted = reunite([born, at_work(before.clone())]).unwrap();
        assert_eq!(value(&parted, "z").as_deref(), Some("1"));
        assert_eq!(parted, reunite([at_work(before.clone())]).unwrap());
        let early = reunite([at_work(high), at_work(before)]);
        assert!(matches!(early, Err(Unwhole::Early(shard)) if shard == ShardId::new(3)));
    }

    #[test]
    fn a_shard_goes_on_from_one_that_held_every_key() {
        let mut kv = KvState::default();
        let wrote = WriteBatch::new().put("a", "kept");
        let _wrote = kv.apply(Version::new(1), Command::Kv(wrote)).sure();
        let mut draft = Draft::new(kv.version());
        draft.put("z", "undecided");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(SpaceId::DEFAULT, "z"),
            Deadline::ZERO,
            draft.into_part(SpaceId::DEFAULT),
        );
        let _held = kv
            .apply(Version::new(2), Command::Prepare(prepare.unwrap()))
            .sure();
        let before = Shard::whole(SpaceId::DEFAULT, ShardId::new(7));
        let ledger = Ledger::new(ShardState::new(before.clone(), kv.clone())).on(proving());

        let parted = reunite([ledger.clone()]).unwrap();
        let mut bytes = Vec::new();
        parted.encode(&mut bytes).unwrap();
        assert_eq!(Parted::decode(&bytes).as_ref(), Ok(&parted), "reads back");
        let after = Shard::whole(SpaceId::new(3), ShardId::new(8));
        let proving = proving();
        let renamed = parted.renamed(after.clone(), proving.clone()).unwrap();
        assert_eq!(renamed.shard(), ShardId::new(8));
        let born = Ledger::born(renamed.clone()).unwrap();
        assert_eq!((born.shard(), born.terms()), (&after, &proving));
        assert_eq!(born.kv().get(b"a").unwrap().as_deref(), Some(&b"kept"[..]));
        assert_eq!(born.kv().get(b"z").unwrap(), None, "never committed");
        assert_eq!(born.kv().pending().count(), 0, "nor held");
        assert_eq!(ledger.kv().pending().count(), 1, "the old one goes on");

        let split = Split::new("m", ShardId::new(9), before.epoch());
        let left = before.split(&split).unwrap().left().clone();
        assert_eq!(renamed.renamed(left.clone(), Terms::first()), None);
        let part = Ledger::new(ShardState::new(left, kv));
        let missing = Spans::from(Span::new("m", End::Unbounded).unwrap());
        let refused = reunite([part]).unwrap_err();
        assert!(matches!(refused, Unwhole::Missing(keys) if keys == missing));
        let none = reunite([]).unwrap_err();
        assert!(matches!(none, Unwhole::Missing(keys) if keys == Spans::from(Span::FULL)));
    }
}
