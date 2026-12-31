//! How a client hands a write to a committee: to one member after another
//! in turn, while others watch for what became of it, and to a member that
//! went away only after all the rest.

use std::collections::BTreeSet;

use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt as _, StreamExt as _};
use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::ShardId;

use super::held::Held;
use super::{Budget, Hearing, Usual, Write};
use crate::client::Missed;
use crate::client::agree::Asks;
use crate::remote::{Reply, Request};
use crate::shards::time::Time;
use crate::signed::easing::{Easing, SHORT};
use crate::signed::{STATUS_PAUSE, STATUS_POLLS, watch};

/// What a write is handed in through.
pub(in crate::client) trait Hands: Asks {
    /// Those of `committee` that may be handed a write to `shard`, or be
    /// asked after one, in the order to in the `turn`-th turn, and where
    /// each is reached: those that went away last.
    fn by_turn(
        &self,
        shard: ShardId,
        committee: &BTreeSet<NodeId>,
        turn: usize,
    ) -> Vec<(NodeId, Peer)>;

    /// As [`Asks::answer`], for what is asked about a write: a member that
    /// holds no replica of the shard, or is behind and answers as one, is
    /// asked again no sooner than one that did not answer, as the write
    /// goes to another meanwhile.
    fn hears(
        &self,
        id: NodeId,
        peer: Peer,
        request: &Request,
    ) -> impl Future<Output = Result<Reply, Missed>> + Send;

    /// What `member` of `shard`, with where it is reached, answers to
    /// `request`, a write, unless it does not take it. It counts as missing
    /// from when it is asked until it answers, however long that takes.
    fn takes(
        &self,
        shard: ShardId,
        member: (NodeId, Peer),
        request: &Request,
    ) -> impl Future<Output = Option<Reply>> + Send;

    /// How often it may hand a write on.
    fn budget(&self) -> &Budget;

    /// Whether the member `id` counts as away.
    fn away(&self, id: NodeId) -> bool;

    /// How long its writes take to settle.
    fn usual(&self) -> &Usual;

    /// Notes that `members` did not answer what others answered since.
    fn passed_by(&self, members: &BTreeSet<NodeId>);
}

/// Hands `write` to a member of `committee`, and asks after it until enough
/// members agree what became of each of its ingresses, or for as long as one
/// may settle: what they agreed on, with `hearing` to hear them.
pub(in crate::client) async fn settle(
    (through, time): (&(impl Hands + Sync), &impl Time),
    committee: &BTreeSet<NodeId>,
    write: Write<'_>,
    hearing: Hearing,
) -> Vec<Option<Reply>> {
    let handing = Handing {
        through,
        time,
        committee,
        write,
    };
    handing.settle(hearing).await
}

/// The members asked about a write that did not answer yet.
#[derive(Debug, Default)]
struct Waits {
    /// Those asked since the write was last found to take long.
    asked: BTreeSet<NodeId>,
    /// Those asked before.
    late: BTreeSet<NodeId>,
}

impl Waits {
    /// Notes that `members` are asked.
    fn asked<'a>(&mut self, members: impl IntoIterator<Item = &'a (NodeId, Peer)>) {
        self.asked.extend(members.into_iter().map(|(id, _)| *id));
    }

    /// Notes that `member` answered.
    fn answered(&mut self, member: NodeId) {
        let _asked = self.asked.remove(&member);
        let _late = self.late.remove(&member);
    }

    /// Notes that the write takes long.
    fn overdue(&mut self) {
        self.late.append(&mut self.asked);
    }
}

/// A write that is handed to a committee.
#[derive(Debug)]
struct Handing<'a, C, T> {
    through: &'a C,
    time: &'a T,
    committee: &'a BTreeSet<NodeId>,
    write: Write<'a>,
}

impl<C: Hands + Sync, T: Time> Handing<'_, C, T> {
    /// Hands the write in, and asks after it until enough members agree
    /// what became of each of its ingresses, or for as long as one may
    /// settle: what they agreed on, with `hearing` to hear them.
    async fn settle(&self, mut hearing: Hearing) -> Vec<Option<Reply>> {
        let began = self.time.now();
        let mut held = Held::default();
        self.hand_in(&mut hearing, &mut held).await;
        // Members that take longer to settle an ingress than the client
        // waits still hand it on: the client watches for what became of
        // it, as enough members agree once a height they apply settles it,
        // until it settled, or until it expired on every member's clock. A
        // watch that ends unsettled sooner than a pause is asked again soon at
        // first, and then not before the pause is over. In some rounds the write is handed to
        // one more member too, in case the one that took it did not pass
        // it on, or none holds it.
        let mut easing = Easing::default();
        for round in 0..STATUS_POLLS {
            if hearing.heard() {
                break;
            }
            self.round((&mut hearing, &mut held), round, &mut easing)
                .await;
        }
        if hearing.heard() {
            self.through.budget().earn();
            let took = self.time.now().since(began);
            self.through.usual().note(self.write.shard(), took);
        }
        hearing.told()
    }

    /// The `round`-th round: it asks again, after the next of the pauses of
    /// `easing`, until a [`STATUS_PAUSE`] passed since it last asked or
    /// `hearing` heard enough.
    async fn round(
        &self,
        (hearing, held): (&mut Hearing, &mut Held),
        round: u128,
        easing: &mut Easing,
    ) {
        for _ in 0..=SHORT {
            let asked = self.time.now();
            self.ask_round((hearing, held), round).await;
            let took = self.time.now().since(asked);
            if hearing.heard() || took >= STATUS_PAUSE {
                return;
            }
            let pause = easing.next();
            if let Some(left) = pause.checked_sub(took) {
                self.time.pause(left).await;
            }
            if pause == STATUS_PAUSE {
                return;
            }
        }
    }

    /// One time, in the `round`-th round, of asking after the write once it was
    /// handed in: as many members as must agree, in the turn `round`
    /// after its own, watch for the ingresses that `hearing` lacks; in
    /// some rounds one more member is handed the write too, as `held` says
    /// ([`Held::again`]).
    /// It waits for none of them once enough agree.
    async fn ask_round(&self, (hearing, held): (&mut Hearing, &mut Held), round: u128) {
        let unheard = hearing.unheard();
        let watching = watch(
            unheard
                .iter()
                .filter_map(|slot| self.write.asks().get(*slot)),
        );
        let steps = usize::try_from(round).unwrap_or_default();
        let watchers = self
            .by_turn(self.write.turn().saturating_add(steps))
            .take(self.write.wanted());
        let mut asked: FuturesUnordered<_> = watching
            .map(|watching| {
                watchers
                    .map(|member| {
                        let request = Request::Shard(self.write.shard(), watching.clone());
                        self.heard(member, request, unheard.clone()).boxed()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let away = |id| self.through.away(id);
        let again = held.again(round, away, || self.spends());
        let again =
            again.and_then(|more| self.by_turn(self.write.turn().saturating_add(more)).next());
        if let Some(member) = again {
            held.handed([member.0]);
            let request = Request::Shard(self.write.shard(), self.write.submit().clone());
            asked.push(self.heard(member, request, self.write.slots()).boxed());
        }
        while let Some((id, slots, answer)) = asked.next().await {
            match answer {
                Ok(reply) => hearing.hear(id, &slots, reply),
                Err(Missed::Unanswered) => held.lost(id),
                Err(Missed::Late) => {}
            }
            if hearing.heard() {
                break;
            }
        }
    }

    /// Hands the write to one member of the committee, the first of its
    /// turn, and meanwhile has as many members after it as must agree with
    /// it watch for its ingresses, until they do: what they tell goes to
    /// `hearing`. A member that cannot be reached is replaced by the next,
    /// and where those asked differ, as when one lies, the next watches too.
    /// Once the write takes much longer than most do ([`Usual`]), it is
    /// handed to the next member too: that settles it though the first, or
    /// one that watches, just stopped. Meanwhile too, members that went away
    /// are asked whether they are back, which nothing here waits for. Notes
    /// in `held` who holds the write.
    async fn hand_in(&self, hearing: &mut Hearing, held: &mut Held) {
        let probing = std::pin::pin!(self.probe());
        let handing = std::pin::pin!(self.hand_over(hearing, held));
        match futures_util::future::select(probing, handing).await {
            futures_util::future::Either::Left(((), handing)) => handing.await,
            futures_util::future::Either::Right(((), _probing)) => {}
        }
    }

    /// Asks each member of the committee that went away, and that the write
    /// is not to wait for, what became of it, if it is time to: one that
    /// answers at all is back.
    async fn probe(&self) {
        let Some(ask) = self.write.asks().first() else {
            return;
        };
        let request = Request::Shard(self.write.shard(), ask.clone());
        let beside = self.by_turn(self.write.turn()).skip(self.write.wanted());
        let beside: Vec<_> = beside.collect();
        let probed = self.through.probed(&beside);
        let asked = beside
            .into_iter()
            .filter(|(id, _)| probed.contains(id))
            .map(|member| self.heard(member, request.clone(), Vec::new()));
        let _answers = futures_util::future::join_all(asked).await;
    }

    /// As [`Handing::hand_in`], but asks no member whether it is back.
    async fn hand_over(&self, hearing: &mut Hearing, held: &mut Held) {
        let mut members = self.by_turn(self.write.turn()).peekable();
        let handing = Request::Shard(self.write.shard(), self.write.submit().clone());
        let mut asked = FuturesUnordered::new();
        let mut waits = Waits::default();
        let mut handed = members.next();
        let hand = |member: Option<(NodeId, Peer)>| {
            member.map(|member| {
                self.heard(member, handing.clone(), self.write.slots())
                    .boxed()
            })
        };
        waits.asked(handed.iter());
        held.handed(handed.iter().map(|(to, _)| *to));
        asked.extend(hand(handed.clone()));
        let watching =
            watch(self.write.asks()).map(|watching| Request::Shard(self.write.shard(), watching));
        let watched = |member: Option<(NodeId, Peer)>| {
            let request = watching.clone()?;
            Some(self.heard(member?, request, self.write.slots()).boxed())
        };
        for member in members.by_ref().take(self.write.wanted().saturating_sub(1)) {
            waits.asked([&member]);
            asked.extend(watched(Some(member)));
        }
        let overdue = self.through.usual().overdue(self.write.shard());
        while !hearing.heard() {
            let next = match overdue {
                Some(wait) => self.time.within(wait, asked.next()).await,
                None => Some(asked.next().await),
            };
            let Some(next) = next else {
                waits.overdue();
                let more = members.next_if(|_| self.hands_on(handed.as_ref()));
                waits.asked(more.iter());
                held.handed(more.iter().map(|(to, _)| *to));
                asked.extend(hand(more.clone()));
                handed = more.or(handed);
                continue;
            };
            let Some((id, slots, answer)) = next else {
                return;
            };
            waits.answered(id);
            if matches!(answer, Err(Missed::Unanswered)) {
                held.lost(id);
            }
            match answer {
                Ok(reply) => {
                    hearing.hear(id, &slots, reply);
                    // Members that differ leave it to another which is right.
                    let more = members.next_if(|_| hearing.differ(self.write.wanted()));
                    waits.asked(more.iter());
                    asked.extend(watched(more));
                }
                // Only the member handed the write is replaced: a watcher
                // that cannot be reached leaves the rest to the rounds
                // after.
                Err(Missed::Unanswered) if handed.as_ref().is_some_and(|(to, _)| *to == id) => {
                    handed = members.next();
                    waits.asked(handed.iter());
                    held.handed(handed.iter().map(|(to, _)| *to));
                    asked.extend(hand(handed.clone()));
                }
                Err(Missed::Unanswered | Missed::Late) => {}
            }
        }
        self.through.passed_by(&waits.late);
    }

    /// Whether to hand the write that is overdue to one member more than
    /// `handed`: one that went away meanwhile is replaced, as one that cannot
    /// be reached is, and one that did not costs of the budget.
    fn hands_on(&self, handed: Option<&(NodeId, Peer)>) -> bool {
        handed.is_some_and(|(to, _)| self.through.away(*to)) || self.spends()
    }

    /// Whether the budget has one hand more, which this takes.
    fn spends(&self) -> bool {
        self.through.budget().spend(self.time.now())
    }

    /// Makes `request` on the member `id`, reached at `peer`, about the
    /// ingresses in `slots`: the member and the slots, with the reply.
    async fn heard(
        &self,
        (id, peer): (NodeId, Peer),
        request: Request,
        slots: Vec<usize>,
    ) -> (NodeId, Vec<usize>, Result<Reply, Missed>) {
        (id, slots, self.through.hears(id, peer, &request).await)
    }

    /// The members in the order to hand the write to them, or to ask after
    /// it, in the `turn`-th turn, and where each is reached.
    fn by_turn(&self, turn: usize) -> impl Iterator<Item = (NodeId, Peer)> + use<C, T> {
        let members = self
            .through
            .by_turn(self.write.shard(), self.committee, turn);
        members.into_iter()
    }
}
