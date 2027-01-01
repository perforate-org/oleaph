//! What is said on the BFT shards of other nodes, which their apps publish and
//! their transactions tell, believed only as their committees say it.
//!
//! Every member of a shard's committee tells the other nodes what is said
//! there, in the same order. Below, a message that an app publishes stands for
//! either. A node hands a message out
//! once one member more than may lie told it alike: one of them at least
//! is honest, so the app published it. A message reaches those who listen
//! at most once and in order: one that enough members tell only after a
//! later one was handed out is gone.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;

use oleaph_client::Occupants;
use oleaph_codec::Reader;
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Digest, Prefix};
use parking_lot::Mutex;

/// Where a message comes among those the apps of one shard publish: the
/// height it was published at, and its place there.
type Order = (u64, u32);

/// A message the apps of a BFT shard published, by the shard and by where
/// it comes among them: every member of the shard's committee names it
/// alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    shard: ShardId,
    /// The part of the shard that is the app's space's, if many share it.
    area: Option<Prefix>,
    order: Order,
}

impl Notice {
    /// The `place`-th message the apps of `shard` published at `height`.
    #[must_use]
    pub const fn new(shard: ShardId, (height, place): (u64, u32)) -> Self {
        Self {
            shard,
            area: None,
            order: (height, place),
        }
    }

    /// The same, by an app of the space that has `area` of the shard, if it
    /// is not all one space's.
    #[must_use]
    pub fn within(self, area: Option<Prefix>) -> Self {
        Self { area, ..self }
    }

    /// The notice before `channel`, as members name the channel to other
    /// nodes: the shard and the height, eight bytes each, the place, four,
    /// little-endian, and the part of the shard, as [`Prefix::put`].
    ///
    /// # Errors
    ///
    /// When the part's prefix is longer than a `u32` counts.
    pub fn on(&self, channel: &[u8]) -> io::Result<Vec<u8>> {
        let (height, place) = self.order;
        let mut noticed = self.shard.get().to_le_bytes().to_vec();
        noticed.extend_from_slice(&height.to_le_bytes());
        noticed.extend_from_slice(&place.to_le_bytes());
        Prefix::put(self.area.as_ref(), &mut noticed)?;
        noticed.extend_from_slice(channel);
        Ok(noticed)
    }

    /// The notice and the channel that `noticed` holds, if it is whole.
    #[must_use]
    pub fn split(noticed: &[u8]) -> Option<(Self, &[u8])> {
        let mut reader = Reader::new(noticed);
        let shard = ShardId::new(reader.read().ok()?);
        let order = (reader.read().ok()?, reader.read().ok()?);
        let area = Prefix::read(&mut reader).ok()?;
        Some((Self::new(shard, order).within(area), reader.rest()))
    }
}

/// The committees a node believes keep the shards it serves apps of: each
/// shard's spaces, by the ids the node knows them by, and its members.
pub type Believed = BTreeMap<ShardId, (Occupants, BTreeSet<NodeId>)>;

/// What to do with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a message is handed to those who listen, or it is not"
)]
pub enum Verdict {
    /// Hand it to those who listen on the channel of the app of this space,
    /// now.
    Hand(SpaceId),
    /// Keep it from them: too few members told it yet, or it was handed
    /// out, or it came too late.
    Keep,
}

/// What a node heard of what the apps of BFT shards publish, and whom it
/// believes of it.
#[derive(Debug, Default)]
pub struct Vouching(Mutex<Heard>);

#[derive(Debug, Default)]
struct Heard {
    believed: Believed,
    shards: BTreeMap<ShardId, Telling>,
    /// Whether someone told of a shard of a space it knows as none of
    /// the members it believes: the shard may have split, or changed
    /// hands.
    doubted: Doubted,
}

/// Whether what a node believes may be out of date.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Doubted {
    #[default]
    No,
    Yes,
}

/// What was told of one shard.
#[derive(Debug, Default)]
struct Telling {
    /// The last message handed out.
    handed: Option<Order>,
    members: BTreeMap<NodeId, Told>,
}

/// What one member told.
#[derive(Debug, Default)]
struct Told {
    /// The last message it told: it tells them in order, each once.
    last: Option<Order>,
    /// Those not handed out yet, in order.
    waiting: VecDeque<(Order, Digest)>,
}

impl Told {
    /// How many messages of one member wait for others to tell them at
    /// most: past them, the oldest is forgotten.
    const MOST: usize = 1 << 10;

    /// Takes in that the member tells the message at `order`; whether
    /// that is news.
    fn take(&mut self, order: Order, said: Digest) -> bool {
        if self.last.is_some_and(|last| last >= order) {
            return false;
        }
        self.last = Some(order);
        if self.waiting.len() >= Self::MOST {
            let _forgotten = self.waiting.pop_front();
        }
        self.waiting.push_back((order, said));
        true
    }

    /// Forgets the messages up to `order`.
    fn forget(&mut self, order: Order) {
        self.waiting.retain(|(waiting, _)| *waiting > order);
    }

    /// Whether it told that the message at `order` is `said`.
    fn tells(&self, order: Order, said: Digest) -> bool {
        self.waiting
            .binary_search_by_key(&order, |(told, _)| *told)
            .is_ok_and(|at| self.waiting.get(at) == Some(&(order, said)))
    }
}

impl Telling {
    /// Whether the message at `order` may still be handed out: which it
    /// then is, to `space`'s if this node knows whose it is, and what comes
    /// no later is not any more.
    fn hand(&mut self, order: Order, space: Option<SpaceId>) -> Verdict {
        if self.handed.is_some_and(|handed| handed >= order) {
            return Verdict::Keep;
        }
        self.handed = Some(order);
        for told in self.members.values_mut() {
            told.forget(order);
        }
        space.map_or(Verdict::Keep, Verdict::Hand)
    }
}

impl Vouching {
    /// Believes the committees of `believed` of their shards from now on,
    /// and no others.
    pub fn believe(&self, believed: Believed) {
        let heard = &mut *self.0.lock();
        heard.shards.retain(|shard, telling| {
            let members = believed.get(shard).map(|(_, members)| members);
            telling
                .members
                .retain(|member, _| members.is_some_and(|members| members.contains(member)));
            // What was handed out stays so, whoever tells it.
            telling.handed.is_some() || !telling.members.is_empty()
        });
        heard.believed = believed;
    }

    /// Whether it believes a committee of a shard of `space`: such a
    /// space's apps publish through their committees alone.
    #[must_use]
    pub fn knows(&self, space: SpaceId) -> bool {
        self.0.lock().knows(space)
    }

    /// Whether someone it did not believe told of a shard of a space
    /// it knows since it was last asked, so that the committees may be
    /// others by now.
    #[must_use]
    pub fn doubted(&self) -> bool {
        std::mem::take(&mut self.0.lock().doubted) == Doubted::Yes
    }

    /// What to do with the message `notice` names, which this node's own
    /// replica of the shard tells: an app of `space` published it, whose
    /// shard it is, or one of the space that has the notice's part of it.
    #[must_use]
    pub fn own(&self, notice: &Notice, space: SpaceId) -> Verdict {
        let heard = &mut *self.0.lock();
        let space = match notice.area {
            None => Some(space),
            Some(_) => heard.whose(notice, space),
        };
        let telling = heard.shards.entry(notice.shard).or_default();
        telling.hand(notice.order, space)
    }

    /// What to do with the message `notice` names, which `from` tells: an
    /// app of `space`, whose shard it is, or of the space that has the
    /// notice's part of it, published `message` on `channel`.
    #[must_use]
    pub fn heard(
        &self,
        from: NodeId,
        notice: &Notice,
        (space, channel, message): (SpaceId, &[u8], &[u8]),
    ) -> Verdict {
        let heard = &mut *self.0.lock();
        let Some(whose) = heard.whose(notice, space) else {
            return Verdict::Keep;
        };
        let members = match heard.believed.get(&notice.shard) {
            Some((_, members)) if members.contains(&from) => members,
            Some(_) | None => {
                heard.doubted = Doubted::Yes;
                return Verdict::Keep;
            }
        };
        let telling = heard.shards.entry(notice.shard).or_default();
        if telling.handed.is_some_and(|handed| handed >= notice.order) {
            return Verdict::Keep;
        }
        let said = said(whose, channel, message);
        let told = telling.members.entry(from).or_default();
        if !told.take(notice.order, said) {
            return Verdict::Keep;
        }
        let tellers = telling.members.values();
        let alike = tellers
            .filter(|teller| teller.tells(notice.order, said))
            .count();
        let faults = Tolerance::of(members.len()).map(Tolerance::faults);
        if faults.is_some_and(|faults| alike > faults) {
            telling.hand(notice.order, Some(whose))
        } else {
            Verdict::Keep
        }
    }
}

impl Heard {
    fn knows(&self, space: SpaceId) -> bool {
        self.occupants().any(|of| of.of(None) == Some(space))
    }

    /// The space, by the id this node knows it by, whose app published what
    /// `notice` names: `space`, or the one that has the notice's part of the
    /// shard. `None` when it is not known there. One that is known on another
    /// shard may have moved since, or its shard split.
    fn whose(&mut self, notice: &Notice, space: SpaceId) -> Option<SpaceId> {
        let area = notice.area.as_ref();
        let found = |of: &Occupants| of.of(area).filter(|of| area.is_some() || *of == space);
        let there = self.believed.get(&notice.shard);
        let there = there.and_then(|(occupants, _)| found(occupants));
        if there.is_none() && self.occupants().any(|of| found(of).is_some()) {
            self.doubted = Doubted::Yes;
        }
        there
    }

    fn occupants(&self) -> impl Iterator<Item = &Occupants> {
        self.believed.values().map(|(occupants, _)| occupants)
    }
}

/// What names `message` on `channel` of an app of `space`.
fn said(space: SpaceId, channel: &[u8], message: &[u8]) -> Digest {
    let mut said = space.get().to_le_bytes().to_vec();
    for part in [channel, message] {
        said.extend_from_slice(Digest::component(part).bytes());
    }
    Digest::component(&said)
}

#[cfg(test)]
mod tests {
    use oleaph_client::Occupants;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::Prefix;

    use super::{Believed, Notice, Told, Verdict, Vouching};

    const OURS: SpaceId = SpaceId::new(7);
    const SHARD: ShardId = ShardId::new(40);
    const HAND: Verdict = Verdict::Hand(OURS);

    fn committee(members: &[u64]) -> Believed {
        let members = members.iter().map(|id| NodeId::new(*id)).collect();
        [(SHARD, (Occupants::whole(OURS), members))].into()
    }

    fn believing(members: &[u64]) -> Vouching {
        let vouching = Vouching::default();
        vouching.believe(committee(members));
        vouching
    }

    /// What becomes of `message`, the first of `height`, once `from`
    /// tells it.
    fn told(vouching: &Vouching, from: u64, height: u64, message: &[u8]) -> Verdict {
        let notice = Notice::new(SHARD, (height, 0));
        vouching.heard(NodeId::new(from), &notice, (OURS, b"room", message))
    }

    #[test]
    fn a_notice_reads_back_only_whole() {
        let whole = Notice::new(SHARD, (3, 2));
        let part = whole.clone().within(Some(Prefix::new("a/")));
        for (notice, size) in [(whole, 21), (part, 27)] {
            let noticed = notice.on(b"room").unwrap();
            assert_eq!(
                Notice::split(&noticed),
                Some((notice.clone(), &b"room"[..]))
            );
            let bare = notice.on(b"").unwrap();
            assert_eq!(bare.len(), size);
            assert_eq!(Notice::split(&bare), Some((notice, &b""[..])));
            assert_eq!(Notice::split(&noticed[..size - 1]), None);
        }
    }

    #[test]
    fn a_message_is_handed_out_once_one_more_than_may_lie_told_it() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep, "again");
        assert_eq!(told(&vouching, 2, 1, b"ho"), Verdict::Keep, "another");
        assert_eq!(told(&vouching, 3, 1, b"hi"), HAND);
        assert_eq!(told(&vouching, 4, 1, b"hi"), Verdict::Keep, "once");
        assert_eq!(told(&vouching, 4, 2, b"hi"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 2, b"hi"), HAND, "the next");
    }

    #[test]
    fn a_member_s_messages_are_forgotten_up_to_the_one_handed_out() {
        let mut told = Told::default();
        let digest = super::said(OURS, b"room", b"hi");
        for height in 1..=3 {
            assert!(told.take((height, 0), digest));
        }
        told.forget((2, 0));
        let waiting = [1, 2, 3].map(|height| told.tells((height, 0), digest));
        assert_eq!(waiting, [false, false, true]);
    }

    #[test]
    fn a_channel_is_told_apart_from_its_message() {
        let vouching = believing(&[1, 2, 3, 4]);
        let notice = Notice::new(SHARD, (1, 0));
        let heard = |from: u64, channel: &[u8], message: &[u8]| {
            vouching.heard(NodeId::new(from), &notice, (OURS, channel, message))
        };
        assert_eq!(heard(1, b"room", b"hi"), Verdict::Keep);
        assert_eq!(heard(2, b"roomh", b"i"), Verdict::Keep);
        assert_eq!(heard(3, b"room", b"hi"), HAND);
    }

    #[test]
    fn what_comes_after_a_later_message_is_gone() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"first"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 2, b"second"), Verdict::Keep);
        assert_eq!(told(&vouching, 2, 2, b"second"), HAND);
        assert_eq!(told(&vouching, 3, 1, b"first"), Verdict::Keep);
        let notice = |place| Notice::new(SHARD, (2, place));
        assert_eq!(vouching.own(&notice(0), OURS), Verdict::Keep, "handed out");
        assert_eq!(vouching.own(&notice(1), OURS), HAND);
        assert_eq!(vouching.own(&notice(1), OURS), Verdict::Keep, "once");
        assert_eq!(told(&vouching, 4, 2, b"second"), Verdict::Keep);
    }

    #[test]
    fn only_the_committee_is_believed_and_of_its_own_space() {
        let vouching = believing(&[1]);
        assert!(!vouching.doubted());
        assert!(vouching.knows(OURS));
        let theirs = SpaceId::new(8);
        assert!(!vouching.knows(theirs));
        let notice = Notice::new(SHARD, (1, 0));
        let one = NodeId::new(1);
        let of_theirs = vouching.heard(one, &notice, (theirs, b"room", b"hi"));
        assert_eq!(of_theirs, Verdict::Keep);
        assert!(!vouching.doubted(), "a space it does not know");
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep);
        assert!(vouching.doubted(), "node 2 may be a member by now");
        assert!(!vouching.doubted(), "told");
        let split = Notice::new(ShardId::new(41), (1, 0));
        let of_split = vouching.heard(one, &split, (OURS, b"room", b"hi"));
        assert_eq!(of_split, Verdict::Keep);
        assert!(vouching.doubted(), "the shard may have split");
        assert_eq!(told(&vouching, 1, 1, b"hi"), HAND);
    }

    #[test]
    fn a_member_no_more_counts_no_more() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2, 3, 4, 5]));
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2, 3, 4, 5]));
        assert_eq!(told(&vouching, 5, 1, b"hi"), HAND, "2 counts");
        vouching.believe(Believed::new());
        assert_eq!(told(&vouching, 2, 2, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2]));
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep, "handed out");
        assert_eq!(told(&vouching, 2, 2, b"hi"), HAND);
    }

    #[test]
    fn a_member_has_so_many_messages_waiting_and_no_more() {
        let vouching = believing(&[1, 2, 3, 4]);
        let most = u64::try_from(Told::MOST).unwrap();
        for height in 1..=most {
            assert_eq!(told(&vouching, 1, height, b"hi"), Verdict::Keep);
        }
        assert_eq!(told(&vouching, 2, 1, b"hi"), HAND, "all kept");
        for height in most + 1..=most + 2 {
            assert_eq!(told(&vouching, 1, height, b"hi"), Verdict::Keep);
        }
        assert_eq!(told(&vouching, 2, 2, b"hi"), Verdict::Keep, "forgotten");
        assert_eq!(told(&vouching, 2, 3, b"hi"), HAND);
    }

    /// What becomes of `message` of the `nth` height, by an app of the space
    /// that has `area` of `shard`, once `from` tells it.
    fn told_of(
        vouching: &Vouching,
        (from, height): (u64, u64),
        (shard, area): (ShardId, &str),
    ) -> Verdict {
        let notice = Notice::new(shard, (height, 0)).within(Some(Prefix::new(area)));
        vouching.heard(NodeId::new(from), &notice, (OURS, b"room", b"hi"))
    }

    /// A node that knows the space of `area` of `shard` as the first of its
    /// own ids, and another space as the second.
    fn sharing(vouching: &Vouching, (shard, area): (ShardId, &str)) {
        let members: std::collections::BTreeSet<_> = (1..=4).map(NodeId::new).collect();
        let [first, second] = [0, 1].map(|nth| SpaceId::private(nth).unwrap());
        let here = Occupants::default().and(Some(Prefix::new(area)), first);
        let there = Occupants::whole(SpaceId::new(3)).and(Some(Prefix::new("b/")), second);
        let believed = [
            (shard, (here, members.clone())),
            (ShardId::new(50), (there, members)),
        ];
        vouching.believe(believed.into());
    }

    #[test]
    fn a_space_that_shares_a_shard_is_told_by_its_part_of_it() {
        let vouching = Vouching::default();
        sharing(&vouching, (SHARD, "a/"));
        let ours = Verdict::Hand(SpaceId::private(0).unwrap());
        let theirs = Verdict::Hand(SpaceId::private(1).unwrap());
        let other = ShardId::new(50);
        assert_eq!(told_of(&vouching, (1, 1), (SHARD, "a/")), Verdict::Keep);
        assert_eq!(told_of(&vouching, (2, 1), (SHARD, "c/")), Verdict::Keep);
        assert!(!vouching.doubted(), "one that this node knows nowhere");
        assert_eq!(told_of(&vouching, (2, 1), (SHARD, "a/")), ours);
        assert_eq!(told_of(&vouching, (1, 1), (other, "b/")), Verdict::Keep);
        assert_eq!(told_of(&vouching, (2, 1), (other, "b/")), theirs);
        assert_eq!(told(&vouching, 1, 2, b"hi"), Verdict::Keep, "no space's");
        assert!(vouching.knows(SpaceId::new(3)), "whose shard it is");
        assert!(!vouching.knows(SpaceId::private(1).unwrap()));
    }

    #[test]
    fn a_space_that_moved_is_believed_on_its_new_shard_once_found_there() {
        let vouching = Vouching::default();
        sharing(&vouching, (SHARD, "a/"));
        let next = ShardId::new(41);
        assert_eq!(told_of(&vouching, (1, 1), (next, "a/")), Verdict::Keep);
        assert!(vouching.doubted(), "it may have moved there");
        sharing(&vouching, (next, "a/"));
        assert_eq!(told_of(&vouching, (1, 2), (next, "a/")), Verdict::Keep);
        let ours = Verdict::Hand(SpaceId::private(0).unwrap());
        assert_eq!(told_of(&vouching, (2, 2), (next, "a/")), ours);
        assert_eq!(told_of(&vouching, (1, 3), (SHARD, "a/")), Verdict::Keep);
        assert!(vouching.doubted());
    }

    #[test]
    fn a_member_hands_out_itself_what_a_space_it_knows_published() {
        let vouching = Vouching::default();
        sharing(&vouching, (SHARD, "a/"));
        let own = |height, area: &str| {
            let notice = Notice::new(SHARD, (height, 0)).within(Some(Prefix::new(area)));
            vouching.own(&notice, OURS)
        };
        let ours = Verdict::Hand(SpaceId::private(0).unwrap());
        assert_eq!(own(1, "c/"), Verdict::Keep, "one it does not know");
        assert_eq!(own(2, "a/"), ours);
        assert_eq!(own(2, "a/"), Verdict::Keep, "once");
        assert_eq!(told_of(&vouching, (1, 2), (SHARD, "a/")), Verdict::Keep);
        assert_eq!(told_of(&vouching, (2, 2), (SHARD, "a/")), Verdict::Keep);
    }
}
