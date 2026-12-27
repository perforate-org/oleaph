//! How a shard hands on part of its keys, as a split says.

use oleaph_shard::{FieldedShard, Split, Unsplit};
use oleaph_storage::Fielded;

use crate::rejection::{Faulty as _, Undone};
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
