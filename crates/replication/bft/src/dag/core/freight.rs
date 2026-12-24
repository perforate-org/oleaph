//! The parcels a member holds, gives and waits for: the commands that
//! travel apart from the blocks that name them ([`Parcel`]).
//!
//! A member takes a block in once it holds the parcel the block names,
//! so that whoever votes for a block can run it. Of the parcels it is
//! sent that no block it waits with names, it keeps the last of each
//! member, for the block that comes after its parcel: with more, anyone
//! could fill it.
//!
//! A parcel a member is given goes with the first of its blocks that
//! has room for it, once the commands it was given before have gone.
//! Commands given after a parcel may go before it.

use std::collections::{BTreeMap, VecDeque};

use oleaph_consensus::NodeId;

use crate::dag::BlockId;
use crate::dag::{Carried, Parcel};

/// The parcels of one member.
#[derive(Debug, Default)]
pub(super) struct Freight {
    /// The parcels held, by what a header names them.
    held: BTreeMap<Carried, Parcel>,
    /// The parcels given that no block names yet, in the order they
    /// came, each with how many commands go before it.
    given: VecDeque<(usize, Parcel)>,
    /// The blocks that wait for a parcel, each with its author and what
    /// it names.
    awaited: BTreeMap<BlockId, (NodeId, Carried)>,
    /// The last parcel each member sent that no block named.
    early: BTreeMap<NodeId, Parcel>,
}

impl Freight {
    /// Holds `parcel`, whoever names it: one of the member's own.
    pub(super) fn keep(&mut self, parcel: Parcel) {
        let _held = self.held.entry(parcel.named()).or_insert(parcel);
    }

    /// Takes `parcel`, which it was given, to go after the `ahead`
    /// commands given before it.
    pub(super) fn give(&mut self, parcel: Parcel, ahead: usize) {
        self.given.push_back((ahead, parcel));
    }

    /// Notes that `count` commands have gone with a block.
    pub(super) fn drained(&mut self, count: usize) {
        for (ahead, _) in &mut self.given {
            *ahead = ahead.saturating_sub(count);
        }
    }

    /// The parcel that goes with a block with room for `room` bytes, if
    /// one does: the first given, when no command goes before it and it
    /// is no longer than that. The member holds it from then on.
    pub(super) fn next(&mut self, room: u64) -> Option<Carried> {
        let named = self
            .given
            .front()
            .filter(|(ahead, parcel)| 0.eq(ahead) && u64::from(parcel.named().size()).le(&room))
            .map(|(_, parcel)| parcel.named())?;
        let (_, parcel) = self.given.pop_front()?;
        self.keep(parcel);
        Some(named)
    }

    /// Whether every parcel given has gone with a block.
    pub(super) fn idle(&self) -> bool {
        self.given.is_empty()
    }

    /// The parcel `named`, if held.
    pub(super) fn get(&self, named: Carried) -> Option<&Parcel> {
        self.held.get(&named)
    }

    /// Whether the block `id` of `author`, which names the parcel
    /// `named`, waits for it: the member does not hold it. It is then
    /// asked for until it comes.
    pub(super) fn awaits(&mut self, id: BlockId, author: NodeId, named: Carried) -> bool {
        // The parcel may have come before the block.
        let mut senders = self.early.iter();
        let sender = senders.find_map(|(from, parcel)| named.eq(&parcel.named()).then_some(*from));
        if let Some(parcel) = sender.and_then(|from| self.early.remove(&from)) {
            self.keep(parcel);
        }
        let lacked = !self.held.contains_key(&named);
        if lacked {
            let _again = self.awaited.insert(id, (author, named));
        }
        lacked
    }

    /// Whether the block `id` waits for a parcel.
    pub(super) fn waits(&self, id: BlockId) -> bool {
        self.awaited.contains_key(&id)
    }

    /// Takes `parcel`, which `from` sent: whether a block waited for
    /// it. Those blocks wait for it no more. One that no block waits
    /// for it keeps until `from` sends another such.
    pub(super) fn came(&mut self, from: NodeId, parcel: Parcel) -> bool {
        let named = parcel.named();
        let before = self.awaited.len();
        self.awaited.retain(|_, (_, awaited)| named.ne(awaited));
        let waited = self.awaited.len().ne(&before);
        if waited {
            self.keep(parcel);
        } else {
            let _earlier = self.early.insert(from, parcel);
        }
        waited
    }

    /// Lets go of the wait of the block `id`, which the member keeps no
    /// more, for a parcel.
    pub(super) fn settled(&mut self, id: BlockId) {
        let _waited = self.awaited.remove(&id);
    }

    /// Lets go of the parcel `named`, which no block that the member
    /// keeps names any more.
    pub(super) fn forget(&mut self, named: Carried) {
        let _parcel = self.held.remove(&named);
    }

    /// Takes back what one of the member's blocks carried, which never
    /// commits: `count` commands, which go before every parcel given,
    /// and the parcel `named`, which goes first.
    pub(super) fn reload(&mut self, count: usize, named: Option<Carried>) {
        for (ahead, _) in &mut self.given {
            *ahead = ahead.saturating_add(count);
        }
        let parcel = named.and_then(|named| self.held.get(&named).cloned());
        if let Some(parcel) = parcel {
            self.given.push_front((0, parcel));
        }
    }

    /// The parcels that blocks wait for, each with the author of a block
    /// that names it: to ask that member for.
    pub(super) fn lacking(&self) -> impl Iterator<Item = (NodeId, Carried)> + '_ {
        self.awaited.values().copied()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Freight;
    use crate::dag::BlockId;
    use crate::dag::{Batch, Parcel};

    fn parcel(fill: u8, over: usize) -> Parcel {
        Parcel::new(&vec![fill; Batch::LIMIT.saturating_add(over)]).unwrap()
    }

    #[test]
    fn a_parcel_goes_once_the_commands_before_it_have_and_a_block_has_room() {
        let mut freight = Freight::default();
        assert!(freight.idle());
        let (first, second) = (parcel(1, 1), parcel(2, 2));
        let size = u64::from(first.named().size());
        freight.give(first.clone(), 3);
        freight.give(second.clone(), 3);
        assert!(!freight.idle());
        assert_eq!(freight.next(u64::MAX), None, "three commands go before");
        freight.drained(2);
        assert_eq!(freight.next(u64::MAX), None, "one command goes before");
        freight.drained(5);
        assert_eq!(freight.next(size - 1), None, "no room");
        assert_eq!(freight.get(first.named()), None, "not held before it goes");
        assert_eq!(freight.next(size), Some(first.named()));
        assert_eq!(freight.get(first.named()), Some(&first));
        assert_eq!(freight.next(size), None, "the second is a byte longer");
        assert!(!freight.idle());
        assert_eq!(freight.next(size + 1), Some(second.named()));
        assert!(freight.idle());
        assert_eq!(freight.next(u64::MAX), None);
    }

    #[test]
    fn a_parcel_that_comes_brings_in_the_blocks_that_wait_for_it() {
        let mut freight = Freight::default();
        let (wanted, other) = (parcel(1, 1), parcel(2, 1));
        let (one, two) = (BlockId::new([1; 32]), BlockId::new([2; 32]));
        let author = NodeId::new(4);
        assert!(freight.awaits(one, author, wanted.named()));
        assert!(freight.awaits(two, NodeId::new(5), wanted.named()));
        assert!(freight.waits(one) && freight.waits(two));
        assert!(!freight.waits(BlockId::new([3; 32])));
        let lacking: Vec<_> = freight.lacking().collect();
        assert_eq!(
            lacking,
            [(author, wanted.named()), (NodeId::new(5), wanted.named())]
        );
        assert!(!freight.came(author, other), "the blocks wait for another");
        assert!(freight.waits(one));
        assert!(freight.came(author, wanted.clone()));
        assert!(!freight.waits(one) && !freight.waits(two));
        assert_eq!(freight.lacking().count(), 0);
        assert_eq!(freight.get(wanted.named()), Some(&wanted));
        assert!(!freight.awaits(one, author, wanted.named()), "held now");
        assert!(!freight.waits(one));
    }

    #[test]
    fn a_parcel_and_a_wait_are_let_go_with_the_block_that_names_them() {
        let mut freight = Freight::default();
        let (held, lacked) = (parcel(1, 1), parcel(2, 1));
        let two = BlockId::new([2; 32]);
        freight.keep(held.clone());
        assert!(freight.awaits(two, NodeId::new(4), lacked.named()));
        freight.settled(two);
        assert!(!freight.waits(two), "the block waits no more");
        assert_eq!(freight.get(held.named()), Some(&held));
        freight.forget(held.named());
        assert_eq!(freight.get(held.named()), None);
    }

    #[test]
    fn what_a_block_that_never_commits_carried_goes_before_the_rest() {
        let mut freight = Freight::default();
        let (first, second) = (parcel(1, 1), parcel(2, 1));
        freight.give(first.clone(), 0);
        assert_eq!(freight.next(u64::MAX), Some(first.named()));
        freight.give(second.clone(), 0);
        // The block with the parcel, and one before it with two commands.
        freight.reload(0, Some(first.named()));
        freight.reload(2, None);
        assert_eq!(freight.next(u64::MAX), None, "two commands go before");
        freight.drained(2);
        assert_eq!(freight.next(u64::MAX), Some(first.named()));
        assert_eq!(freight.next(u64::MAX), Some(second.named()));
        assert!(freight.idle());
    }

    #[test]
    fn the_last_parcel_of_each_member_is_kept_for_the_block_that_names_it() {
        let mut freight = Freight::default();
        let (first, second, third) = (parcel(1, 1), parcel(2, 1), parcel(3, 1));
        let (four, five) = (NodeId::new(4), NodeId::new(5));
        assert!(!freight.came(four, first.clone()), "no block waits for it");
        assert!(!freight.came(five, second.clone()));
        assert!(!freight.came(four, third.clone()));
        // Not held until a block names it.
        assert_eq!(freight.get(second.named()), None);
        let one = BlockId::new([1; 32]);
        assert!(
            freight.awaits(one, four, first.named()),
            "another came since"
        );
        assert!(!freight.awaits(BlockId::new([2; 32]), four, second.named()));
        assert_eq!(freight.get(second.named()), Some(&second));
        assert!(!freight.awaits(BlockId::new([3; 32]), five, third.named()));
        assert_eq!(freight.get(third.named()), Some(&third));
        assert_eq!(freight.lacking().count(), 1);
    }

    #[test]
    fn a_members_own_parcel_is_held_whoever_names_it() {
        let mut freight = Freight::default();
        let own = parcel(9, 1);
        freight.keep(own.clone());
        assert_eq!(freight.get(own.named()), Some(&own));
        assert!(!freight.awaits(BlockId::new([1; 32]), NodeId::new(1), own.named()));
    }
}
