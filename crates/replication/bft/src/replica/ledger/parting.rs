//! How a shard hands on part of its keys, as a split says.

use oleaph_shard::{FieldedShard, Shard, Split, Unsplit};
use oleaph_storage::Fielded;

use crate::rejection::{Faulty as _, Undone};
use crate::replica::certified::Touched;
use crate::replica::imports::Imports;
use crate::replica::listing::{Issue, Parted, Unlisted};
use crate::replica::rules::apps::Apps;
use crate::replica::terms::Terms;

/// The shards that come of `issue`, which the registry records, on the terms
/// `born`: the ones a split of `state` made, with what `apps` keeps, or one
/// founded beside it.
///
/// A split waits only for a prepared transaction or an open import, which wait
/// the first as much as the rest: none is made, or all are. Each new shard
/// starts on the terms that list its committee and leaves.
pub(super) fn issued(
    (state, touched): (&mut FieldedShard, &mut Touched),
    (imports, apps): (&Imports, &Apps),
    (issue, born): (&Issue, Terms),
) -> Result<Option<Parted>, Undone<Unlisted>> {
    match issue {
        Issue::Split(_) if !imports.is_empty() => Err(Unlisted::Importing.into()),
        Issue::Split(split) => {
            let made = part(state, touched, split)?;
            Ok(made.map(|right| Parted::new(right, born).with(apps.split_off())))
        }
        Issue::Founded(shard) => {
            let shard = Shard::whole(state.shard().space(), *shard);
            Ok(Some(Parted::founded(shard, born)))
        }
    }
}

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
            if state.kv().fields().is_some() {
                touched.refiled();
            }
            for record in right.kv().all_versions() {
                let (key, _) = record.faulty()?;
                touched.key(&key, None);
            }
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
