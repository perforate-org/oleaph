//! Checking the signatures a message carries before the replica holds
//! its state for it.
//!
//! A member checks each block's signature as it takes the block in, and
//! each ingress's, and that of the request a call in it carries, as a
//! height applies it, both while the replica holds its state, which
//! clients and timers wait for. Checking them first, without the hold and
//! on as many cores as there are, lets the checks under it find each done
//! already: [`oleaph_crypto`] remembers the good signatures lately checked,
//! and each command what was read of it ([`Docket`]). What the member
//! decides is the same, only sooner.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

use oleaph_crypto::Trust;
use oleaph_shard::Shard;

use crate::committee::Vouchers;
use crate::dag::{BlockId, Lane, Member, Message};
use crate::order::callers::Callers;
use crate::order::{Addressee, Asked, Docket, Gist, Ingress, Order};
use crate::replica::moment;
use crate::vertex::{Block, Lean};
use crate::view::Time;

/// What a replica checks signatures with: who signs its epoch's blocks,
/// the shard its ingresses are for, and whose chains its callers' are.
#[derive(Debug, Clone)]
pub(super) struct Foresight {
    vouchers: Vouchers,
    shard: Shard,
    trust: Trust,
    callers: Callers,
    /// The name of the shard's space, if it has one.
    name: Option<Arc<str>>,
}

impl Foresight {
    /// What `member` checks signatures with at `now`.
    pub(super) fn of(member: &Member, now: Time) -> Self {
        let vouchers = member.vouchers().clone();
        // Before the first height of an epoch, its ledger does not know who
        // sits.
        let mut callers = member.callers().clone();
        callers.sit(&vouchers, now);
        Self {
            vouchers,
            shard: member.shard(),
            trust: member.trust().clone(),
            callers,
            name: member.name().cloned(),
        }
    }

    /// Whom this node signs an ingress of its own for.
    pub(super) fn addressee(&self) -> Addressee {
        Addressee::new(&self.shard, &self.vouchers)
    }

    /// Whether `message` carries signatures to check.
    pub(super) const fn signed(message: &Message) -> bool {
        matches!(
            message,
            Message::Blocks(_) | Message::Section(_) | Message::Lean(_) | Message::Parcel(_)
        )
    }

    /// The names of the blocks `messages` carry.
    pub(super) fn named<'m>(messages: impl IntoIterator<Item = &'m Message>) -> BTreeSet<BlockId> {
        let vertices = messages.into_iter().flat_map(|message| match message {
            Message::Blocks(blocks) => blocks.iter().map(Block::vertex).collect(),
            Message::Lean(lean) => vec![lean.vertex()],
            Message::Section(_)
            | Message::Parcel(_)
            | Message::Want(_)
            | Message::Round(..)
            | Message::All(_)
            | Message::Holds(..)
            | Message::More(..)
            | Message::Need(_)
            | Message::State(_)
            | Message::Part(..)
            | Message::Manifest(..)
            | Message::Chunk(..)
            | Message::Twigs(..)
            | Message::Leaves(..)
            | Message::Sits(_)
            | Message::Asks(..)
            | Message::Stays(_)
            | Message::Succeeded(_)
            | Message::Awaits => Vec::new(),
        });
        vertices.map(|vertex| vertex.header().id()).collect()
    }

    /// Adds to `due` the signatures `message` carries to check: of its
    /// blocks, and of the orders they or it carry, but for the blocks in
    /// `checked`, to which it adds those it takes. The orders of a parcel or a
    /// section are checked as of `now`, a block's as of the time it says it was made.
    pub(super) fn gather<'m>(
        &self,
        message: &'m Message,
        now: Time,
        checked: &mut BTreeSet<BlockId>,
        due: &mut Vec<Due<'m>>,
    ) {
        if let Message::Blocks(blocks) = message {
            let new = blocks.iter();
            for block in new.filter(|block| checked.insert(block.header().id())) {
                let made = block.header().proposed_at();
                let commands = block.batch().commands();
                due.push(Due::Block(block));
                due.extend(commands.flat_map(|command| self.carried(command.docket(), made)));
            }
        } else if let Message::Section(section) = message {
            let commands = section.commands().iter();
            due.extend(commands.flat_map(|command| self.carried(command.docket(), now)));
        } else if let Message::Lean(lean) = message {
            if checked.insert(lean.header().id()) {
                due.push(Due::Lean(lean));
            }
        } else if let Message::Parcel(parcel) = message {
            due.extend(self.carried(&Docket::new(parcel.bytes()), now));
        }
    }

    /// Checks the signatures `due`, on several threads when there are many,
    /// and counts the good ones.
    pub(super) fn check(&self, due: Vec<Due<'_>>) -> usize {
        let hands = threads(due.len(), oleaph_hands::cores());
        let good = oleaph_hands::check(due, hands, |one| self.one(&one));
        good.into_iter().sum()
    }

    fn one(&self, due: &Due<'_>) -> usize {
        match due {
            Due::Block(block) => {
                let committee = self.vouchers.committee();
                usize::from(block.verify(committee, self.vouchers.domain()).is_ok())
            }
            Due::Lean(lean) => {
                let committee = self.vouchers.committee();
                usize::from(lean.check(committee, self.vouchers.domain()).is_ok())
            }
            Due::Order(gist, time) => {
                let spoken = gist.spoken((&self.shard, &self.callers), *time, &self.trust);
                usize::from(spoken.is_ok())
            }
            Due::Request(gist, place, time) => {
                let when = (moment(*time), &self.trust);
                let name = self.name.as_deref();
                usize::from(name.is_some_and(|name| gist.foretells(*place, name, when)))
            }
        }
    }

    /// What `ingress`, which this node is to sign at `now`, asks, with the
    /// request it carries, if any, checked.
    pub(super) fn asked(&self, ingress: &Ingress, now: Time) -> Asked {
        let asked = Asked::of(ingress);
        let when = (moment(now), &self.trust);
        let name = self.name.as_deref();
        let _good = name.is_some_and(|name| asked.foretells(name, when));
        asked
    }

    /// The signatures that the order of `docket` carries, to check as of
    /// `time`.
    pub(super) fn carried(&self, docket: &Docket, time: Time) -> Vec<Due<'static>> {
        // What names a caller this member is yet to learn of is checked as
        // its height applies it.
        let gist = docket.read(&self.callers);
        gist.map_or_else(|_| Vec::new(), |gist| Due::of(&gist, time))
    }

    /// The order of `gist`, of the bytes `bytes`, as a block is to carry it:
    /// with a number in place of its caller's chain of keys, if every
    /// member will know it by that.
    pub(super) fn abridge(&self, gist: Gist, bytes: Vec<u8>) -> Docket {
        Docket::abridged(gist, bytes, &self.callers)
    }

    /// How many bytes `ingress`, which asks `asked`, takes in a block.
    pub(super) fn length(&self, ingress: &Ingress, asked: &Asked) -> usize {
        asked.length(ingress, &self.callers)
    }

    /// The order of `bytes` as a block is to carry it, its signature
    /// checked as of `time`, the lane it waits in, which `lane` tells, and
    /// until when it may apply, if not for ever.
    /// Bytes that are no order wait with those of anyone.
    pub(super) fn abridged(
        &self,
        bytes: Vec<u8>,
        time: Time,
        lane: impl FnOnce(&Gist) -> Lane,
    ) -> (Docket, Lane, Option<Time>) {
        let Ok(order) = Order::decode(&bytes) else {
            return (Docket::new(bytes), Lane::Strangers, None);
        };
        let until = order.expiry();
        let docket = self.abridge(Gist::of(order), bytes);
        let gist = docket.read(&self.callers);
        let lane = gist.map_or(Lane::Strangers, |gist| lane(&gist));
        let _good = self.check(self.carried(&docket, time));
        (docket, lane, until)
    }

    /// Whether the signature of the ingress or ingresses that the order of
    /// `gist` carries is good, as of `time`.
    pub(super) fn good(&self, gist: &Gist, time: Time) -> bool {
        gist.spoken((&self.shard, &self.callers), time, &self.trust)
            .is_ok()
    }
}

/// A signature to check.
#[derive(Debug)]
pub(super) enum Due<'m> {
    /// A block's own.
    Block(&'m Block),
    /// That of one without its commands.
    Lean(&'m Lean),
    /// That of the ingress or ingresses of an order, as of a time.
    Order(Arc<Gist>, Time),
    /// That of the request that the call of the ingress at a place in an
    /// order carries, as of a time.
    Request(Arc<Gist>, usize, Time),
}

impl Due<'_> {
    /// Those that the order of `gist` carries, to check as of `time`.
    fn of(gist: &Arc<Gist>, time: Time) -> Vec<Self> {
        let requests = gist.requests();
        let mut due: Vec<_> = requests
            .map(|place| Self::Request(Arc::clone(gist), place, time))
            .collect();
        if gist.speaker().is_some() {
            due.push(Self::Order(Arc::clone(gist), time));
        }
        due
    }
}

/// How many signatures are worth a thread: one takes a few hundredths of a
/// millisecond to check, and a waiting thread about one to wake.
const SHARE: usize = 4;

/// How many threads check `due` signatures where `cores` run at once.
fn threads(due: usize, cores: NonZeroUsize) -> NonZeroUsize {
    NonZeroUsize::new(due.div_ceil(SHARE)).map_or(NonZeroUsize::MIN, |shares| shares.min(cores))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use futures_channel::oneshot;
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Chain, SigningKey, Trust};
    use oleaph_shard::ShardState;
    use oleaph_storage::{
        Ahead, Call, Claim, Command, Deadline, Digest, Face, Primary, RequestHead, Scout, SpaceId,
        Span, TxnId, Version,
    };
    use oleaph_wal::Options;

    use super::super::desk::Desk;
    use super::super::intake::Listener;
    use super::{Foresight, SHARE, threads};
    use crate::dag::{Config, Member, Voter};
    use crate::fixture::{caller, ingress, key, keyring, shard, vouchers, whom};
    use crate::order::callers::Callers;
    use crate::order::{Asked, Docket, Ingress, Order, SignedBatch, SignedIngress};
    use crate::replica::Ledger;
    use crate::view::Time;

    /// The time of a clock that starts with the shard.
    const START: Time = Time::ZERO;

    fn foresight() -> Foresight {
        let mut callers = Callers::default();
        callers.sit(&vouchers(), START);
        Foresight {
            vouchers: vouchers(),
            shard: shard(),
            trust: Trust::keys_only(),
            callers,
            name: Some("games".into()),
        }
    }

    /// An ingress that carries a request `by` signed, to buy `what`.
    fn asking(by: &SigningKey, what: u8) -> Ingress {
        let command = Command::Call(called(by, what)).encode().unwrap();
        ingress(1, what, command.payload().to_vec())
    }

    /// The first phase of [`asking`]'s call, which runs across shards.
    fn ahead(by: &SigningKey, what: u8) -> Ingress {
        let made = (SpaceId::DEFAULT, called(by, what));
        let ran = (Digest::component(b"asks"), Deadline::from_millis(1));
        let shards = vec![(Span::FULL.into(), Version::new(1))];
        let claim = Claim::new(made, ran, Scout::default(), shards).unwrap();
        let primary = Primary::new(SpaceId::DEFAULT, "app/shop/n");
        let txn = (TxnId::new(7), primary, Deadline::from_millis(1_000));
        let ahead = Ahead::new(txn, claim, 0).unwrap();
        let command = Command::Ahead(Box::new(ahead)).encode().unwrap();
        ingress(1, what, command.payload().to_vec())
    }

    /// The call of a request `by` signed, to buy `what`.
    fn called(by: &SigningKey, what: u8) -> Call {
        let target = format!("/games/shop/buy?arg={what}");
        let request = RequestHead::new(
            ("POST", "node", &target),
            Vec::new(),
            Deadline::from_millis(9),
        )
        .sign(b"", Chain::direct(key(1).verifying_key()), by)
        .unwrap();
        let app = "shop".parse().unwrap();
        oleaph_web::proven(request, b"", ("games", &app), Face::Procedures).unwrap()
    }

    #[test]
    fn the_requests_calls_carry_are_checked_too() {
        let foresight = foresight();
        let good = |order: Order| {
            let docket = Docket::new(order.encode());
            foresight.check(foresight.carried(&docket, START))
        };
        let alone = SignedIngress::sign(&caller(), &whom(), asking(&key(1), 1));
        assert_eq!(good(Order::Command(alone)), 2, "its own and the request's");
        let stolen = SignedIngress::sign(&caller(), &whom(), asking(&key(2), 1));
        assert_eq!(good(Order::Command(stolen)), 1, "another signed it");
        let across = SignedIngress::sign(&caller(), &whom(), ahead(&key(1), 1));
        assert_eq!(good(Order::Command(across)), 2, "of a call across shards");
        // More than one thread's share.
        let many = (1..=20).map(|what| asking(&key(1), what)).collect();
        let batch = SignedBatch::sign(&caller(), &whom(), many).unwrap();
        assert_eq!(good(Order::Batch(batch)), 21, "each of a batch");
        let plain = SignedIngress::sign(&caller(), &whom(), ingress(1, 1, b"put".to_vec()));
        assert_eq!(good(Order::Command(plain)), 1, "no request");
        assert_eq!(foresight.check(Vec::new()), 0);
        let of_none = foresight.carried(&Docket::new(Order::Tick.encode()), START);
        assert!(of_none.is_empty(), "it carries none");
        let grounded = SignedIngress::sign(&caller(), &whom(), asking(&key(1), 1));
        let grounded = Order::Grounded(grounded, Vec::new());
        assert_eq!(good(grounded), 1, "its request as it applies");
    }

    #[test]
    fn the_request_a_node_signs_for_is_checked_before_it_waits() {
        let checked = |ingress: &Ingress| foresight().asked(ingress, START).is_checked();
        assert!(checked(&asking(&key(1), 1)));
        assert!(!checked(&ingress(1, 1, b"put".to_vec())), "none to check");
        let nameless = Foresight {
            name: None,
            ..foresight()
        };
        let unknown = nameless.asked(&asking(&key(1), 1), START);
        assert!(!unknown.is_checked(), "whom it is for is not known yet");
        assert!(unknown.request().is_some());
    }

    #[test]
    fn as_many_are_signed_together_as_travel_together() {
        let mut foresight = foresight();
        let asked = |seen: &Foresight| {
            let ingress = asking(&key(1), 100);
            seen.length(&ingress, &Asked::of(&ingress))
        };
        let whole = asked(&foresight);
        let user = asking(&key(1), 100);
        assert_eq!(whole, user.command().len(), "its user is not known");
        // As many as go together by what they take whole, and one more.
        let count = SignedBatch::share([whole; SignedBatch::MAX]) + 1;
        let batches = |seen: &Foresight| {
            let desk = Desk::default();
            for _ in 0..count {
                let ingress = asking(&key(1), 100);
                let wants = Asked::of(&ingress);
                let _charge = desk.put((ingress, wants), Listener::alone(oneshot::channel().0));
            }
            desk.sign(&caller(), seen).len()
        };
        assert_eq!(batches(&foresight), 2, "one does not fit");
        let mut chain = Vec::new();
        Chain::direct(key(1).verifying_key())
            .encode(&mut chain)
            .unwrap();
        foresight.callers.hear_user(&chain, START);
        let short = asked(&foresight);
        assert_eq!(whole - short, chain.len() - 12, "a number for the user");
        assert_eq!(batches(&foresight), 1, "all travel together");
    }

    #[test]
    fn a_member_checks_requests_ahead_for_the_name_its_ledger_goes_by() {
        let good = |ledger: Ledger| {
            let dir = tempfile::tempdir().unwrap();
            let config = Config::new(NodeId::new(1), key(1), vouchers());
            let voter = Voter::new(config, keyring(dir.path(), 1));
            let beat = Duration::from_millis(1);
            let member = Member::open(dir.path(), Options::default(), voter, ledger, beat).unwrap();
            let foresight = Foresight::of(&member, Time::ZERO);
            let order = SignedIngress::sign(&caller(), &whom(), asking(&key(1), 1));
            let docket = Docket::new(Order::Command(order).encode());
            foresight.check(foresight.carried(&docket, START))
        };
        let ledger = || Ledger::new(ShardState::default());
        assert_eq!(
            good(ledger().named("games")),
            2,
            "its own and the request's"
        );
        assert_eq!(good(ledger().named("other")), 1, "of another space");
        assert_eq!(good(ledger()), 1, "of none that has a name");
    }

    #[test]
    fn as_many_threads_check_as_have_a_share_to_do() {
        let threads = |due| threads(due, NonZeroUsize::new(8).unwrap()).get();
        assert_eq!([0, 1, SHARE].map(threads), [1, 1, 1]);
        assert_eq!(threads(SHARE + 1), 2);
        assert_eq!(threads(SHARE * 100), 8, "no more than there are cores");
    }
}
