//! Whether a member's committee decides its epoch still.
//!
//! Once more than `f` members went on to the next epoch, whoever comes by
//! the keys that the rest hold still can sign blocks of the last epoch with
//! up to `2f` of them: too few to end it, but enough, beside old blocks
//! of the others, to have a member that lags decide what nobody else
//! did. So a member takes blocks in only while a quorum of its committee
//! said lately that it has not gone on ([`Stay`]), as a client believes the
//! committee only then ([`CHECKED_FOR`]). None says so of an epoch it went on
//! from: its key of that is gone. One that closed the epoch and waits for a
//! quorum to do so says it still, for others may need its blocks to
//! close the epoch too (`specs/tenure`, `specs/settle`, `lean/Dag/Epochs.lean`).
//!
//! What it is sent before it knows, it holds back.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::NodeId;

use super::{Message, Supply};
use crate::dag::{Config, Nonce, Stay};
use crate::view::{Epoch, Time};

/// How long a quorum's word that it decides an epoch still counts. What is
/// assumed of a thief is that it does not come by the keys of `f + 1`
/// members within as long of their leaving the epoch.
pub const CHECKED_FOR: Duration = Duration::from_secs(600);

/// How long after it asked a quorum the member asks again: long before that
/// quorum's word counts no more.
const ASKED_FOR: Duration = Duration::from_secs(300);

/// The most pieces a member holds back of each of the others: it asks again
/// for what it drops.
const HELD: usize = 64;

/// What a member knows of whether its committee decides its epoch still, and
/// what others asked it of that.
#[derive(Debug, Default)]
pub(in crate::dag) struct Staying {
    /// What it asked last, and when.
    asked: Option<(Nonce, Time)>,
    /// Who answered that.
    stay: BTreeSet<NodeId>,
    /// When it asked the last quorum that answered.
    checked: Option<Time>,
    /// What it was sent since that counts no more.
    held: BTreeMap<NodeId, Vec<Supply>>,
    /// What others asked that it is yet to answer: one that is behind them
    /// may come to the epoch.
    asks: BTreeMap<NodeId, (Epoch, Nonce)>,
    /// Whom it answered since its last beat: each once.
    answered: BTreeSet<NodeId>,
    /// Whom it asked again since its last beat, as they asked: each once.
    returned: BTreeSet<NodeId>,
}

impl Staying {
    /// Whether the member of `config`, whose own word counts too, may take
    /// in blocks at `now`.
    pub(in crate::dag) fn is_checked(&self, now: Time) -> bool {
        self.checked
            .is_some_and(|checked| now <= checked.after(CHECKED_FOR))
    }

    /// Whether it is to ask anew at `now`.
    pub(in crate::dag) fn is_due(&self, now: Time) -> bool {
        self.asked
            .is_none_or(|(_, asked)| now > asked.after(ASKED_FOR))
    }

    /// Asks with `nonce`, which nobody could foretell, at `now`: what was
    /// answered before counts no longer toward a quorum.
    pub(in crate::dag) fn ask(&mut self, config: &Config, nonce: Nonce, now: Time) {
        self.asked = Some((nonce, now));
        self.stay.clear();
        self.count(config);
    }

    /// What to send those of `others` that have not answered.
    pub(in crate::dag) fn asking(&self, epoch: Epoch, others: &[NodeId]) -> Vec<(NodeId, Message)> {
        let Some((nonce, asked)) = self.asked else {
            return Vec::new();
        };
        if self.checked == Some(asked) {
            return Vec::new();
        }
        let silent = others.iter().filter(|other| !self.stay.contains(other));
        silent
            .map(|other| (*other, Message::Asks(epoch, nonce)))
            .collect()
    }

    /// What to send `from`, which just asked of `epoch`, when it has not
    /// answered: one that asks may have started since it was asked, and lost
    /// that. Members that start one after the other, as those of the half a
    /// shard gave up do, know of each other as soon as the last of a quorum
    /// started, not a beat later.
    pub(in crate::dag) fn returning(
        &mut self,
        epoch: Epoch,
        from: NodeId,
    ) -> Vec<(NodeId, Message)> {
        let asks = self.asking(epoch, &[from]);
        if asks.is_empty() || !self.returned.insert(from) {
            return Vec::new();
        }
        asks
    }

    /// Learns that `from` said `stay`, of the committee of `config`.
    pub(in crate::dag) fn hear(&mut self, config: &Config, from: NodeId, stay: &Stay) {
        let sound = |(nonce, _)| stay.verify(from, nonce, config.vouchers()).is_ok();
        if !self.stay.contains(&from) && self.asked.is_some_and(sound) {
            let _new = self.stay.insert(from);
            self.count(config);
        }
    }

    /// Notes when it asked, once a quorum answered, itself among them if
    /// it votes.
    fn count(&mut self, config: &Config) {
        let own = usize::from(config.key().is_some());
        let stay = self.stay.len().saturating_add(own);
        if stay >= config.vouchers().committee().quorum() {
            self.checked = self.asked.map(|(_, asked)| asked);
        }
    }

    /// Keeps what was `brought` until it may be taken in, as far as there
    /// is room: the blocks that others make meanwhile. Whole bursts and
    /// parcels are long, and come again when it asks for them.
    pub(in crate::dag) fn hold(&mut self, brought: Vec<(NodeId, Supply)>) {
        for (from, load) in brought {
            let short = match &load {
                Supply::Blocks(blocks) => blocks.len() <= 1,
                Supply::Section(_) | Supply::Lean(_) => true,
                Supply::Parcel(_) => false,
            };
            let held = self.held.entry(from).or_default();
            if short && held.len() < HELD {
                held.push(load);
            }
        }
    }

    /// What it held back.
    pub(in crate::dag) fn release(&mut self) -> Vec<(NodeId, Supply)> {
        let held = std::mem::take(&mut self.held).into_iter();
        let held = held.flat_map(|(from, loads)| loads.into_iter().map(move |load| (from, load)));
        held.collect()
    }

    /// Notes that `from` asked with `nonce` whether the member went on from
    /// `epoch`.
    pub(in crate::dag) fn asked(&mut self, from: NodeId, epoch: Epoch, nonce: Nonce) {
        let _before = self.asks.insert(from, (epoch, nonce));
    }

    /// Lets the members it answered ask again, and asks those that do.
    pub(in crate::dag) fn beat(&mut self) {
        self.answered.clear();
        self.returned.clear();
    }

    /// The answers of the member of `config` to those that asked of its
    /// epoch and had none since its last beat.
    pub(in crate::dag) fn answers(&mut self, config: &Config) -> Vec<(NodeId, Message)> {
        let epoch = config.epoch();
        // It says nothing of an epoch it went on from.
        self.asks.retain(|_, (of, _)| *of >= epoch);
        let answered = &mut self.answered;
        let mut answers = Vec::new();
        self.asks.retain(|from, (of, nonce)| {
            if *of != epoch || !answered.insert(*from) {
                return true;
            }
            let stay = config.stays(*nonce);
            answers.extend(stay.map(|stay| (*from, Message::Stays(Box::new(stay)))));
            false
        });
        answers
    }

    /// The member goes on to another epoch: nobody said anything of that, and
    /// what others asked of it is still to be answered.
    pub(in crate::dag) fn enter(&mut self) {
        let asks = std::mem::take(&mut self.asks);
        *self = Self::default();
        self.asks = asks;
    }
}

#[cfg(test)]
mod tests {
    use super::{ASKED_FOR, CHECKED_FOR, HELD, Staying};
    use crate::dag::sync::Supply;
    use crate::dag::{Config, Core, Event, Message, Nonce, Parcel, Stay};
    use crate::fixture::{DOMAIN, key, vouchers};
    use crate::vertex::{Batch, Command};
    use crate::view::{Epoch, Time};
    use oleaph_consensus::NodeId;

    const FIRST: Nonce = Nonce::new([1; Nonce::LEN]);
    const SECOND: Nonce = Nonce::new([2; Nonce::LEN]);

    fn config(node: u64) -> Config {
        Config::new(NodeId::new(node), key(node), vouchers())
    }

    /// The word of `node`, asked with `nonce`.
    fn stay(node: u64, nonce: Nonce) -> Stay {
        Stay::sign(&key(node), DOMAIN, nonce)
    }

    fn others() -> Vec<NodeId> {
        [2, 3, 4].map(NodeId::new).to_vec()
    }

    /// Whom `sent` is to, all of it of the check.
    fn whom(sent: &[(NodeId, Message)]) -> Vec<u64> {
        assert!(
            sent.iter()
                .all(|(_, message)| matches!(message, Message::Asks(..) | Message::Stays(_)))
        );
        sent.iter().map(|(to, _)| to.get()).collect()
    }

    #[test]
    fn a_quorum_with_the_member_itself_says_so_for_a_while() {
        let (own, asked) = (config(1), Time::new(5));
        let mut staying = Staying::default();
        assert!(staying.is_due(asked));
        assert!(staying.asking(Epoch::FIRST, &others()).is_empty());
        staying.ask(&own, FIRST, asked);
        assert_eq!(whom(&staying.asking(Epoch::FIRST, &others())), [2, 3, 4]);
        staying.hear(&own, NodeId::new(2), &stay(2, FIRST));
        staying.hear(&own, NodeId::new(2), &stay(2, FIRST));
        assert!(!staying.is_checked(asked), "one other, twice");
        assert_eq!(whom(&staying.asking(Epoch::FIRST, &others())), [3, 4]);
        staying.hear(&own, NodeId::new(4), &stay(4, FIRST));
        assert!(staying.is_checked(asked), "three of four");
        assert!(staying.asking(Epoch::FIRST, &others()).is_empty());
        let last = asked.after(CHECKED_FOR);
        assert!(staying.is_checked(last));
        assert!(!staying.is_checked(last.after(CHECKED_FOR)));
        // It asks anew long before, and what it knew counts meanwhile.
        assert!(!staying.is_due(asked.after(ASKED_FOR)));
        let due = asked.after(ASKED_FOR.saturating_add(ASKED_FOR / 2));
        assert!(staying.is_due(due));
        staying.ask(&own, SECOND, due);
        assert!(staying.is_checked(last));
        assert_eq!(whom(&staying.asking(Epoch::FIRST, &others())), [2, 3, 4]);
        staying.enter();
        assert!(!staying.is_checked(asked), "not of the epoch after");
    }

    #[test]
    fn one_that_does_not_vote_needs_the_word_of_a_quorum_of_others() {
        let own = Config::follower(NodeId::new(5), vouchers());
        let mut staying = Staying::default();
        staying.ask(&own, FIRST, Time::new(1));
        for node in [1, 2] {
            staying.hear(&own, NodeId::new(node), &stay(node, FIRST));
        }
        assert!(!staying.is_checked(Time::new(1)));
        staying.hear(&own, NodeId::new(3), &stay(3, FIRST));
        assert!(staying.is_checked(Time::new(1)));
    }

    #[test]
    fn what_was_said_to_another_question_or_by_another_counts_for_nothing() {
        let own = config(1);
        let mut staying = Staying::default();
        staying.hear(&own, NodeId::new(3), &stay(3, FIRST));
        staying.ask(&own, FIRST, Time::new(1));
        staying.hear(&own, NodeId::new(2), &stay(2, FIRST));
        staying.ask(&own, SECOND, Time::new(2));
        staying.hear(&own, NodeId::new(3), &stay(3, FIRST));
        staying.hear(&own, NodeId::new(3), &stay(4, SECOND));
        let elsewhere = Stay::sign(&key(3), crate::Domain::new([3; 32]), SECOND);
        staying.hear(&own, NodeId::new(3), &elsewhere);
        staying.hear(&own, NodeId::new(4), &stay(4, SECOND));
        assert!(!staying.is_checked(Time::new(2)), "the word of one other");
        assert_eq!(whom(&staying.asking(Epoch::FIRST, &others())), [2, 3]);
    }

    #[test]
    fn it_answers_each_once_a_beat_and_of_its_own_epoch_alone() {
        let own = config(1);
        let mut staying = Staying::default();
        let [two, three] = [2, 3].map(NodeId::new);
        staying.asked(two, Epoch::FIRST, FIRST);
        staying.asked(three, Epoch::new(1), FIRST);
        let answers = staying.answers(&own);
        let said = Message::Stays(Box::new(stay(1, FIRST)));
        assert_eq!(answers, [(two, said)], "the other asks too early");
        staying.asked(two, Epoch::FIRST, SECOND);
        assert!(staying.answers(&own).is_empty(), "it had one");
        staying.beat();
        let again = Message::Stays(Box::new(stay(1, SECOND)));
        assert_eq!(staying.answers(&own), [(two, again)]);
        staying.enter();
        let after = crate::Vouchers::new(Epoch::new(1), vouchers().committee().clone(), DOMAIN);
        let after = Config::new(NodeId::new(1), key(1), after);
        staying.asked(two, Epoch::FIRST, FIRST);
        assert_eq!(whom(&staying.answers(&after)), [3], "of the last, nothing");
    }

    #[test]
    fn it_asks_one_that_asks_and_did_not_answer_again_once_a_beat() {
        let own = config(1);
        let mut staying = Staying::default();
        let [two, three] = [2, 3].map(NodeId::new);
        assert!(staying.returning(Epoch::FIRST, two).is_empty());
        staying.ask(&own, FIRST, Time::new(1));
        let again = Message::Asks(Epoch::FIRST, FIRST);
        assert_eq!(staying.returning(Epoch::FIRST, two), [(two, again)]);
        assert!(staying.returning(Epoch::FIRST, two).is_empty(), "once");
        staying.beat();
        assert_eq!(whom(&staying.returning(Epoch::FIRST, two)), [2]);
        staying.hear(&own, three, &stay(3, FIRST));
        assert!(staying.returning(Epoch::FIRST, three).is_empty());
    }

    #[test]
    fn it_holds_back_so_much_of_each_and_nothing_long() {
        let mut staying = Staying::default();
        let command = Command::new(vec![1; 9]).unwrap();
        let section = Batch::fill(&mut [command].into()).sections()[0].clone();
        let [two, three] = [2, 3].map(NodeId::new);
        let piece = Supply::Section(section);
        let parcel =
            Supply::Parcel(Parcel::new(&vec![1; (Batch::LIMIT >> 2).saturating_add(1)]).unwrap());
        staying.hold(vec![(two, parcel), (three, piece.clone())]);
        staying.hold(vec![(two, piece); HELD.saturating_add(1)]);
        let held = staying.release();
        let of = |node| held.iter().filter(|(from, _)| *from == node).count();
        assert_eq!((of(two), of(three)), (HELD, 1));
        assert!(staying.release().is_empty(), "once");
    }

    #[test]
    fn it_holds_back_a_block_and_no_burst_of_them() {
        let mut staying = Staying::default();
        let made = Core::new(config(2).restless())
            .handle(Event::Start)
            .made()
            .to_vec();
        assert_eq!(made.len(), 1);
        let two = NodeId::new(2);
        let burst = [made.clone(), made.clone()].concat();
        staying.hold(vec![(two, Supply::Blocks(burst))]);
        staying.hold(vec![(two, Supply::Blocks(made.clone()))]);
        assert_eq!(staying.release(), [(two, Supply::Blocks(made))]);
    }
}
