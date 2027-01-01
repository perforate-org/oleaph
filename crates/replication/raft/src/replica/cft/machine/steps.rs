//! What the entries a replica applies do to its state, in short: its
//! [`Footprint`], which it compares with the others'.

use oleaph_cft::{Footprint, Index};
use oleaph_release::Course;
use oleaph_shard::ShardId;
use oleaph_storage::{Lifetime, Noted, Stored};
use xxhash_rust::xxh3::xxh3_128;

const PUT: u8 = 0;
const REMOVED: u8 = 1;
const TXN: u8 = 2;
const HANDED: u8 = 3;
const GRAPHED: u8 = 4;
const COURSE: u8 = 5;

/// What one entry did so far, as the state tells of it.
///
/// It takes in what every replica does alike: what was written, where
/// transactions stand, which keys changed hands and what was made of the graph.
/// It leaves out what a replica does in its own way and is right: on which
/// medium it keeps a key, and which versions it forgot, as a read or an image
/// of its own may need them.
///
/// The order within one entry does not show, so that nothing is made of the
/// order in which a medium tells of it. What an entry wrote under a key it
/// tells once.
#[derive(Debug, Default)]
pub(super) struct Steps {
    sum: u128,
    /// What is being taken in.
    step: Vec<u8>,
}

impl Steps {
    /// The next entry begins.
    pub(super) const fn begin(&mut self) {
        self.sum = 0;
    }

    /// Takes in `noted`, if all replicas do as much.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        self.step.clear();
        let step = &mut self.step;
        match noted {
            Noted::Put(version, key, stored) => {
                step.push(if stored.is_some() { PUT } else { REMOVED });
                step.extend_from_slice(&version.get().to_le_bytes());
                let lifetime = stored.map_or(Lifetime::Lasting, Stored::lifetime);
                lifetime.encode(step);
                let value = stored.map_or(&[][..], |stored| stored.value());
                // The value may be long: it is not copied.
                step.extend_from_slice(&xxh3_128(value).to_le_bytes());
                step.extend_from_slice(key);
            }
            Noted::Txn(id) => {
                step.push(TXN);
                step.extend_from_slice(&id.get().to_le_bytes());
            }
            Noted::Handed(span) => {
                step.push(HANDED);
                // A span that is too long to encode was in no entry.
                span.encode(step).unwrap_or_default();
            }
            Noted::Graphed(made) => {
                step.push(GRAPHED);
                // Nor was a change that is.
                made.encode(step).unwrap_or_default();
            }
            // How a replica keeps its keys, and what it forgot of them; the
            // moments too, which it forgets with them.
            Noted::Key(..)
            | Noted::Wrote(_)
            | Noted::Forgot(..)
            | Noted::Moment(_)
            // What `Put` and `Graphed` say in full.
            | Noted::Took(..)
            | Noted::Partition(_)
            // What changes no state.
            | Noted::Published(..)
            | Noted::Burned(_)
            | Noted::Logged(..)
            | _ => return,
        }
        self.sum = self.sum.wrapping_add(xxh3_128(step));
    }

    /// Takes in that the shard is on `course`.
    pub(super) fn took(&mut self, course: Course) {
        self.step.clear();
        self.step.push(COURSE);
        course.encode(&mut self.step);
        self.sum = self.sum.wrapping_add(xxh3_128(&self.step));
    }

    /// The footprint once the entry at `index`, before which it was `before`,
    /// did all this.
    pub(super) fn after(&self, before: Footprint, index: Index) -> Footprint {
        mixed(before, index.get(), self.sum)
    }
}

/// That of the first state of the shard `right`, which one whose footprint was
/// `before` splits off at `index`.
pub(super) fn split_off(before: Footprint, index: Index, right: ShardId) -> Footprint {
    mixed(before, index.get(), u128::from(right.get()))
}

fn mixed(before: Footprint, index: u64, did: u128) -> Footprint {
    let mut all = [0; 40];
    let parts = before.get().to_le_bytes().into_iter();
    let parts = parts.chain(index.to_le_bytes()).chain(did.to_le_bytes());
    for (byte, part) in all.iter_mut().zip(parts) {
        *byte = part;
    }
    Footprint::new(xxh3_128(&all))
}

#[cfg(test)]
mod tests {
    use oleaph_cft::{Footprint, Index};
    use oleaph_shard::ShardId;
    use oleaph_storage::{Noted, TxnId, Version};

    use super::{Steps, split_off};

    const FIRST: Index = Index::new(1);

    /// That of an entry that did `noted`, in this order.
    fn of<'noted>(noted: impl IntoIterator<Item = Noted<'noted>>) -> Footprint {
        let mut steps = Steps::default();
        steps.noted(Noted::Txn(TxnId::new(99)));
        steps.begin();
        noted.into_iter().for_each(|noted| steps.noted(noted));
        steps.after(Footprint::NONE, FIRST)
    }

    #[test]
    fn the_order_within_an_entry_does_not_show_and_how_often_does() {
        let [one, two] = [1, 2].map(|id| Noted::Txn(TxnId::new(id)));
        assert_eq!(of([one, two]), of([two, one]));
        assert_ne!(of([one, one]), of([one]));
        assert_ne!(of([one, one]), of([]), "they do not undo each other");
    }

    #[test]
    fn what_a_replica_does_in_its_own_way_does_not_show() {
        let removed = Noted::Put(Version::new(1), b"k", None);
        assert_ne!(of([removed]), of([]));
        assert_eq!(of([removed, Noted::Key(b"k", None)]), of([removed]));
    }

    #[test]
    fn where_an_entry_is_and_what_was_before_it_show() {
        let steps = Steps::default();
        let first = steps.after(Footprint::NONE, FIRST);
        assert_ne!(first, steps.after(Footprint::NONE, Index::new(2)));
        assert_ne!(first, steps.after(first, FIRST));
        let halves = [1, 2].map(|right| split_off(first, FIRST, ShardId::new(right)));
        assert_ne!(halves[0], halves[1]);
        assert!(!halves.contains(&first));
    }
}
