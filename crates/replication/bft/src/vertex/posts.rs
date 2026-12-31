//! The orders by which the committee changes itself or its shard that a
//! member offers until a height holds them.
//!
//! A command waits in one block of the member it was given. That is not
//! enough for an endorsement, or for the key a member votes with next: the
//! change of the committee may need those of every member that follows the
//! rules, and the blocks of one that is far away may never reach a leader in
//! time. So all of them offer each ([`Event::Posts`]), and again while no
//! height holds it: a leader block refers to blocks of a quorum, one of
//! which at least is of a member that follows the rules and has one such
//! offer among its blocks above the floor.
//!
//! An offer goes for as many rounds as a quarter of the way to the floor
//! without another. While there is something to offer, the member's other
//! commands leave room for that ([`Quota::sparing`]).
//!
//! [`Event::Posts`]: crate::dag::Event::Posts
//! [`Quota::sparing`]: crate::dag::Quota::sparing

use std::collections::{BTreeMap, VecDeque};

use super::batch::Batch;
use super::lanes::Load;
use super::parcel::Given;
use crate::header::{Depth, Round};
use crate::order::{Order, Place};

/// How many bytes of offers one block carries at most, but for a parcel: 1
/// MiB. They go again while no height holds them, so a long list of them
/// leaves blocks room to come soon.
const MOST: u64 = 1_048_576;

/// An order by which a committee changes itself or its shard, for a member
/// to offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    place: Place,
    given: Given,
}

impl Post {
    /// `order`, if it is one of those ([`Place::of`]) and no longer than a
    /// parcel.
    pub(crate) fn of(order: &Order) -> Option<Self> {
        let place = Place::of(order)?;
        let given = Given::new(order.encode()).ok()?;
        Some(Self { place, given })
    }

    /// Which of the orders of its kind it is.
    pub(crate) const fn place(&self) -> Place {
        self.place
    }

    /// The order as it encodes.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.given.bytes()
    }
}

/// An order no height holds yet, and the round it was offered in last: the
/// one the member had come to, when it has not been.
#[derive(Debug)]
struct Turn {
    given: Given,
    offered: Round,
}

/// What a member offers, and in which of its blocks it did.
#[derive(Debug, Default)]
pub(crate) struct Posts {
    held: BTreeMap<Place, Turn>,
    /// The round of its last block that carries offers.
    last: Option<Round>,
}

impl Posts {
    /// Offers `posts` from now on, at `round`, and nothing else. One that
    /// takes the place of another is offered when that would have been: who
    /// posts one after another has none offered the more often.
    pub(crate) fn renew(&mut self, posts: Vec<Post>, round: Round) {
        let mut before = std::mem::take(&mut self.held);
        let posts = posts.into_iter().map(|Post { place, given }| {
            let offered = before.remove(&place).map_or(round, |turn| turn.offered);
            (place, Turn { given, offered })
        });
        self.held = posts.collect();
    }

    /// Whether there is nothing to offer.
    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// What the member's block of `round` offers, if it is time to and the
    /// block has room for `room` bytes: as much as goes with a block, what
    /// was offered longest ago first. The floors lie `depth` deep.
    pub(crate) fn lade(&mut self, round: Round, depth: Depth, room: u64) -> Option<Load> {
        let every = depth.between_offers();
        let due = |turn: &Turn| turn.offered.get().saturating_add(every) <= round.get();
        if !self.held.values().any(due) {
            return None;
        }
        let mut turns: Vec<&mut Turn> = self.held.values_mut().collect();
        turns.sort_by_key(|turn| turn.offered);
        let load = Self::load(turns, round, room)?;
        self.last = Some(round);
        Some(load)
    }

    /// The first of `turns` that go with a block of `round` with room for
    /// `room` bytes: a parcel goes alone.
    fn load(mut turns: Vec<&mut Turn>, round: Round, room: u64) -> Option<Load> {
        let first = turns.first_mut()?;
        if let Given::Long(parcel) = &first.given {
            if u64::from(parcel.named().size()) > room {
                return None;
            }
            let apart = Load::Apart(parcel.clone());
            first.offered = round;
            return Some(apart);
        }
        let mut left = room.min(MOST);
        let mut waiting = VecDeque::new();
        for turn in turns {
            let Given::Short(command) = &turn.given else {
                continue;
            };
            let framed = u64::try_from(command.framed()).unwrap_or(u64::MAX);
            let Some(after) = left.checked_sub(framed) else {
                break;
            };
            left = after;
            waiting.push_back(command.clone());
            turn.offered = round;
        }
        (!waiting.is_empty()).then(|| Load::Along(Batch::fill(&mut waiting)))
    }

    /// Whether the member's last block, of `round`, carries offers, which go
    /// again on their own, and nothing else.
    pub(crate) fn offered(&self, round: Round) -> bool {
        self.last == Some(round)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::{MOST, Post, Posts};
    use crate::fixture::{DOMAIN, change_to, key};
    use crate::header::{Depth, Round};
    use crate::order::{Order, Place};
    use crate::vertex::{Command, Given, Load, Parcel};

    /// The floors lie so deep that offers go every four rounds.
    const DEPTH: Depth = Depth::new(16);

    /// Something for a member to offer: `given`, in the place of member
    /// `node`'s endorsement of a change.
    fn post(node: u64, given: impl Into<Given>) -> Post {
        let change = change_to(1, &[1, 2, 3]).change().clone();
        let endorsement =
            crate::committee::Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), &change);
        let place = Place::of(&Order::Endorse(change, endorsement)).unwrap();
        let given = given.into();
        Post { place, given }
    }

    fn command(tag: u8, len: usize) -> Command {
        Command::new(vec![tag; len]).unwrap()
    }

    /// The tags of what the block of `round` offers: `None` when it is
    /// another's turn.
    fn offers(posts: &mut Posts, round: u64, room: u64) -> Option<Vec<u8>> {
        match posts.lade(Round::new(round), DEPTH, room)? {
            Load::Along(batch) => {
                let tags = batch.commands().map(|command| command.as_bytes()[0]);
                Some(tags.collect())
            }
            Load::Apart(parcel) => Some(vec![parcel.bytes()[0]]),
        }
    }

    #[test]
    fn an_offer_goes_every_quarter_of_the_way_to_a_floor() {
        let mut posts = Posts::default();
        assert_eq!(offers(&mut posts, 9, u64::MAX), None, "nothing to offer");
        posts.renew(vec![post(1, command(1, 9))], Round::new(3));
        assert_eq!(offers(&mut posts, 6, u64::MAX), None, "it is new");
        assert_eq!(offers(&mut posts, 7, 12), None, "no room");
        assert_eq!(offers(&mut posts, 7, 13), Some(vec![1]));
        assert!(posts.offered(Round::new(7)) && !posts.offered(Round::new(6)));
        assert_eq!(offers(&mut posts, 10, u64::MAX), None);
        // One that comes later goes along, and one that takes the place of
        // another when that would have gone.
        let later = vec![post(1, command(3, 9)), post(2, command(2, 9))];
        posts.renew(later, Round::new(10));
        assert_eq!(offers(&mut posts, 11, u64::MAX), Some(vec![3, 2]));
        assert_eq!(offers(&mut posts, 14, u64::MAX), None);
        assert!(!posts.offered(Round::new(7)) && posts.offered(Round::new(11)));
        posts.renew(Vec::new(), Round::new(14));
        assert!(posts.is_empty());
        assert_eq!(offers(&mut posts, 99, u64::MAX), None);
    }

    #[test]
    fn what_does_not_go_with_one_block_goes_with_the_next() {
        let mut posts = Posts::default();
        let long = command(0, Command::LIMIT);
        assert_eq!(u64::try_from(4 * long.framed()), Ok(MOST));
        let of = |tag: u8| post(tag.into(), command(tag, Command::LIMIT));
        posts.renew((1..=6).map(of).collect(), Round::new(1));
        assert_eq!(offers(&mut posts, 5, u64::MAX), Some(vec![1, 2, 3, 4]));
        assert_eq!(offers(&mut posts, 6, u64::MAX), Some(vec![5, 6, 1, 2]));
        assert_eq!(offers(&mut posts, 7, u64::MAX), None);
        // Those that waited longest first.
        assert_eq!(offers(&mut posts, 9, u64::MAX), Some(vec![3, 4, 1, 2]));
    }

    #[test]
    fn a_parcel_is_offered_alone() {
        let mut posts = Posts::default();
        let parcel = Parcel::new(&vec![2; Command::LIMIT + 1]).unwrap();
        let size = u64::from(parcel.named().size());
        let all = vec![
            post(1, command(1, 9)),
            post(2, parcel),
            post(3, command(3, 9)),
        ];
        posts.renew(all, Round::new(1));
        assert_eq!(offers(&mut posts, 5, u64::MAX), Some(vec![1, 3]));
        assert_eq!(offers(&mut posts, 6, size - 1), None, "no room");
        assert_eq!(offers(&mut posts, 6, size), Some(vec![2]));
        assert_eq!(offers(&mut posts, 7, u64::MAX), None);
    }
}
