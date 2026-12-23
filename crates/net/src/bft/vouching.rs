//! What the apps of the BFT shards of other nodes publish, believed only
//! as their committees say it.
//!
//! Every member of a shard's committee tells the other nodes what the
//! shard's apps publish, in the same order. A node hands a message out
//! once one member more than may lie told it alike: one of them at least
//! is honest, so the app published it. A message reaches those who listen
//! at most once and in order: one that enough members tell only after a
//! later one was handed out is gone.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oleaph_consensus::{NodeId, Tolerance};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::Digest;
use parking_lot::Mutex;

/// Where a message comes among those the apps of one shard publish: the
/// height it was published at, and its place there.
type Order = (u64, u32);

/// A message the apps of a BFT shard published, by the shard and by where
/// it comes among them: every member of the shard's committee names it
/// alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice {
    shard: ShardId,
    order: Order,
}

impl Notice {
    /// The `place`-th message the apps of `shard` published at `height`.
    #[must_use]
    pub const fn new(shard: ShardId, (height, place): (u64, u32)) -> Self {
        Self {
            shard,
            order: (height, place),
        }
    }

    /// The notice before `channel`, as members name the channel to other
    /// nodes: the shard and the height, eight bytes each, and the place,
    /// four, little-endian.
    #[must_use]
    pub fn on(self, channel: &[u8]) -> Vec<u8> {
        let (height, place) = self.order;
        let mut noticed = self.shard.get().to_le_bytes().to_vec();
        noticed.extend_from_slice(&height.to_le_bytes());
        noticed.extend_from_slice(&place.to_le_bytes());
        noticed.extend_from_slice(channel);
        noticed
    }

    /// The notice and the channel that `noticed` holds, if it is whole.
    #[must_use]
    pub fn split(noticed: &[u8]) -> Option<(Self, &[u8])> {
        let (shard, rest) = noticed.split_first_chunk::<8>()?;
        let (height, rest) = rest.split_first_chunk::<8>()?;
        let (place, channel) = rest.split_first_chunk::<4>()?;
        let order = (u64::from_le_bytes(*height), u32::from_le_bytes(*place));
        let shard = ShardId::new(u64::from_le_bytes(*shard));
        Some((Self::new(shard, order), channel))
    }
}

/// The committees a node believes keep the shards it serves apps of: each
/// shard's namespace, and its members.
pub type Believed = BTreeMap<ShardId, (NamespaceId, BTreeSet<NodeId>)>;

/// What to do with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a message is handed to those who listen, or it is not"
)]
pub enum Verdict {
    /// Hand it to those who listen, now.
    Hand,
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
    /// Whether someone told of a shard of a namespace it knows as none of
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
    /// then is, and what comes no later is not any more.
    fn hand(&mut self, order: Order) -> Verdict {
        if self.handed.is_some_and(|handed| handed >= order) {
            return Verdict::Keep;
        }
        self.handed = Some(order);
        for told in self.members.values_mut() {
            told.forget(order);
        }
        Verdict::Hand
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

    /// Whether it believes a committee of a shard of `namespace`: such a
    /// namespace's apps publish through their committees alone.
    #[must_use]
    pub fn knows(&self, namespace: NamespaceId) -> bool {
        self.0.lock().knows(namespace)
    }

    /// Whether someone it did not believe told of a shard of a namespace
    /// it knows since it was last asked, so that the committees may be
    /// others by now.
    #[must_use]
    pub fn doubted(&self) -> bool {
        std::mem::take(&mut self.0.lock().doubted) == Doubted::Yes
    }

    /// What to do with the message `notice` names, which this node's own
    /// replica of the shard tells.
    #[must_use]
    pub fn own(&self, notice: Notice) -> Verdict {
        let heard = &mut *self.0.lock();
        let telling = heard.shards.entry(notice.shard).or_default();
        telling.hand(notice.order)
    }

    /// What to do with the message `notice` names, which `from` tells: an
    /// app of `namespace` published `message` on `channel`.
    #[must_use]
    pub fn heard(
        &self,
        from: NodeId,
        notice: Notice,
        (namespace, channel, message): (NamespaceId, &[u8], &[u8]),
    ) -> Verdict {
        let heard = &mut *self.0.lock();
        let members = match heard.believed.get(&notice.shard) {
            Some((of, members)) if *of == namespace && members.contains(&from) => members,
            Some(_) | None => {
                if heard.knows(namespace) {
                    heard.doubted = Doubted::Yes;
                }
                return Verdict::Keep;
            }
        };
        let telling = heard.shards.entry(notice.shard).or_default();
        if telling.handed.is_some_and(|handed| handed >= notice.order) {
            return Verdict::Keep;
        }
        let said = said(channel, message);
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
            telling.hand(notice.order)
        } else {
            Verdict::Keep
        }
    }
}

impl Heard {
    fn knows(&self, namespace: NamespaceId) -> bool {
        self.believed.values().any(|(of, _)| *of == namespace)
    }
}

/// What names `message` on `channel`.
fn said(channel: &[u8], message: &[u8]) -> Digest {
    let parts = [Digest::component(channel), Digest::component(message)];
    let bytes = parts.iter().flat_map(Digest::bytes).copied();
    Digest::component(&bytes.collect::<Vec<u8>>())
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_shard::{NamespaceId, ShardId};

    use super::{Believed, Notice, Told, Verdict, Vouching};

    const OURS: NamespaceId = NamespaceId::new(7);
    const SHARD: ShardId = ShardId::new(40);

    fn committee(members: &[u64]) -> Believed {
        let members = members.iter().map(|id| NodeId::new(*id)).collect();
        [(SHARD, (OURS, members))].into()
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
        vouching.heard(NodeId::new(from), notice, (OURS, b"room", message))
    }

    #[test]
    fn a_notice_reads_back_only_whole() {
        let notice = Notice::new(SHARD, (3, 2));
        let noticed = notice.on(b"room");
        assert_eq!(Notice::split(&noticed), Some((notice, &b"room"[..])));
        assert_eq!(Notice::split(&notice.on(b"")), Some((notice, &b""[..])));
        assert_eq!(Notice::split(&noticed[..19]), None);
    }

    #[test]
    fn a_message_is_handed_out_once_one_more_than_may_lie_told_it() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep, "again");
        assert_eq!(told(&vouching, 2, 1, b"ho"), Verdict::Keep, "another");
        assert_eq!(told(&vouching, 3, 1, b"hi"), Verdict::Hand);
        assert_eq!(told(&vouching, 4, 1, b"hi"), Verdict::Keep, "once");
        assert_eq!(told(&vouching, 4, 2, b"hi"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 2, b"hi"), Verdict::Hand, "the next");
    }

    #[test]
    fn a_member_s_messages_are_forgotten_up_to_the_one_handed_out() {
        let mut told = Told::default();
        let digest = super::said(b"room", b"hi");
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
            vouching.heard(NodeId::new(from), notice, (OURS, channel, message))
        };
        assert_eq!(heard(1, b"room", b"hi"), Verdict::Keep);
        assert_eq!(heard(2, b"roomh", b"i"), Verdict::Keep);
        assert_eq!(heard(3, b"room", b"hi"), Verdict::Hand);
    }

    #[test]
    fn what_comes_after_a_later_message_is_gone() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"first"), Verdict::Keep);
        assert_eq!(told(&vouching, 1, 2, b"second"), Verdict::Keep);
        assert_eq!(told(&vouching, 2, 2, b"second"), Verdict::Hand);
        assert_eq!(told(&vouching, 3, 1, b"first"), Verdict::Keep);
        let notice = |place| Notice::new(SHARD, (2, place));
        assert_eq!(vouching.own(notice(0)), Verdict::Keep, "handed out");
        assert_eq!(vouching.own(notice(1)), Verdict::Hand);
        assert_eq!(vouching.own(notice(1)), Verdict::Keep, "once");
        assert_eq!(told(&vouching, 4, 2, b"second"), Verdict::Keep);
    }

    #[test]
    fn only_the_committee_is_believed_and_of_its_own_namespace() {
        let vouching = believing(&[1]);
        assert!(!vouching.doubted());
        assert!(vouching.knows(OURS));
        let theirs = NamespaceId::new(8);
        assert!(!vouching.knows(theirs));
        let notice = Notice::new(SHARD, (1, 0));
        let one = NodeId::new(1);
        let of_theirs = vouching.heard(one, notice, (theirs, b"room", b"hi"));
        assert_eq!(of_theirs, Verdict::Keep);
        assert!(!vouching.doubted(), "a namespace it does not know");
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep);
        assert!(vouching.doubted(), "node 2 may be a member by now");
        assert!(!vouching.doubted(), "told");
        let split = Notice::new(ShardId::new(41), (1, 0));
        let of_split = vouching.heard(one, split, (OURS, b"room", b"hi"));
        assert_eq!(of_split, Verdict::Keep);
        assert!(vouching.doubted(), "the shard may have split");
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Hand);
    }

    #[test]
    fn a_member_no_more_counts_no_more() {
        let vouching = believing(&[1, 2, 3, 4]);
        assert_eq!(told(&vouching, 1, 1, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2, 3, 4, 5]));
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2, 3, 4, 5]));
        assert_eq!(told(&vouching, 5, 1, b"hi"), Verdict::Hand, "2 counts");
        vouching.believe(Believed::new());
        assert_eq!(told(&vouching, 2, 2, b"hi"), Verdict::Keep);
        vouching.believe(committee(&[2]));
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Keep, "handed out");
        assert_eq!(told(&vouching, 2, 2, b"hi"), Verdict::Hand);
    }

    #[test]
    fn a_member_has_so_many_messages_waiting_and_no_more() {
        let vouching = believing(&[1, 2, 3, 4]);
        let most = u64::try_from(Told::MOST).unwrap();
        for height in 1..=most {
            assert_eq!(told(&vouching, 1, height, b"hi"), Verdict::Keep);
        }
        assert_eq!(told(&vouching, 2, 1, b"hi"), Verdict::Hand, "all kept");
        for height in most + 1..=most + 2 {
            assert_eq!(told(&vouching, 1, height, b"hi"), Verdict::Keep);
        }
        assert_eq!(told(&vouching, 2, 2, b"hi"), Verdict::Keep, "forgotten");
        assert_eq!(told(&vouching, 2, 3, b"hi"), Verdict::Hand);
    }
}
