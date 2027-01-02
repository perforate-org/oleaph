//! The members' consent to a change of the committee, and to a split
//! of the shard, as the heights of an epoch hold it.
//!
//! A member consents through the shard's blocks: its endorsement is a
//! command like any other, and every member that applied the same
//! heights holds the same endorsements. Once a quorum consents to one
//! change, each member offers the change with their signatures, and
//! the first that commits ends the epoch.
//!
//! What a member consents to goes with the blocks of the others as well,
//! if its own come too late (`posts`).

use std::collections::BTreeSet;
use std::io;

use oleaph_consensus::NodeId;
use oleaph_crypto::Signature;
use oleaph_levels::{Heading, Pace, Release, Step, Turn};
use oleaph_shard::{Epoch as SpanEpoch, Shard, ShardId};

use crate::committee::Running;
use crate::committee::{
    Change, ChangeCertificate, Committee, Domain, Endorsement, NextKey, Tenure,
};
use crate::dag::{Config, Given};
use crate::order::Order;
use crate::order::{Consented, Division, Founding, Reshaping};
use crate::rejection::Rejection;
use crate::replica::Annals;
use crate::replica::{AmendmentCertificate, Ledger, Snapshot, annals};

pub(super) use self::posts::Posts;

mod posts;

/// The members' consent in the heights of an epoch, and the
/// change this member offered by it.
#[derive(Debug, Clone, Default)]
pub(super) struct Consents {
    annals: Annals,
    /// The order it offered last, a change with a quorum's consent, to
    /// offer it once.
    urged: Option<Vec<u8>>,
    /// The tenures it offered a key for, to offer each once.
    offered: BTreeSet<Tenure>,
}

impl Consents {
    /// What `state`, a state as a member keeps it, holds of them: none,
    /// if it does not read.
    pub(super) fn kept(state: &[u8]) -> Self {
        Self {
            annals: annals(state).unwrap_or_default(),
            urged: None,
            offered: BTreeSet::new(),
        }
    }

    /// The state of `ledger` at the height it reached, with them and
    /// with `start`, where the committee's consensus starts again
    /// there.
    ///
    /// # Errors
    ///
    /// As [`Ledger::checkpoint_from`].
    pub(super) fn snapshot(&self, ledger: &mut Ledger, start: &[u8]) -> io::Result<Snapshot> {
        ledger.checkpoint_from(&self.annals, start)
    }

    /// What the member of `config`, which runs `running`, consents to, and what
    /// they hold of its committee's consent, where the shard is on `heading`.
    pub(super) const fn of<'member>(
        &'member self,
        config: &'member Config,
        (heading, running): (Heading, Running),
    ) -> Consent<'member> {
        Consent {
            config,
            heading,
            running,
            annals: &self.annals,
        }
    }

    /// Takes the endorsement `command`, which a height of the epoch of
    /// `config` ran, holds, if a member of its committee signed it.
    pub(super) fn note(&mut self, config: &Config, command: &[u8]) {
        let vouchers = config.vouchers();
        let (committee, domain) = (vouchers.committee(), vouchers.domain());
        self.annals
            .consent(committee, domain, config.epoch(), command);
    }

    /// The change a quorum of the committee of `config` consents to,
    /// for the member to give its consensus as a client would, if it
    /// has not given that change yet.
    pub(super) fn urge(&mut self, config: &Config) -> Option<Given> {
        let made = self.annals.endorsed(config.vouchers().committee())?;
        let order = Order::Change(made).encode();
        if self.urged.as_ref() == Some(&order) {
            return None;
        }
        self.urged = Some(order.clone());
        Given::new(order).ok()
    }

    /// Each tenure that a height holds another member's key for and none
    /// of the member of `config`, for it to give its own to its consensus
    /// as a client would, if it was not told to yet: for the epoch after,
    /// and for the shard that a split of the span as it is in `span` makes.
    ///
    /// Not for a shard to found: a member posts a key for that only once it
    /// read itself that the directory asks for the shard, and its operator
    /// lets it found one.
    pub(super) fn renew(&mut self, config: &Config, span: SpanEpoch) -> Vec<Tenure> {
        let mut lacking = Vec::new();
        for tenure in [Tenure::Next, Tenure::Heir(span)] {
            let posted = self.annals.next(config.node(), tenure).is_some();
            if !posted && self.annals.renews(tenure) && self.offered.insert(tenure) {
                lacking.push(tenure);
            }
        }
        lacking
    }
}

/// What a member consents to, and what the heights it applied in its
/// epoch hold of the committee's consent.
#[derive(Debug, Clone, Copy)]
pub struct Consent<'member> {
    config: &'member Config,
    heading: Heading,
    running: Running,
    annals: &'member Annals,
}

impl Consent<'_> {
    /// The member that consents.
    pub(super) const fn node(&self) -> NodeId {
        self.config.node()
    }

    /// Whether the heights hold `order`, one by which the committee changes
    /// itself or its shard. A change they hold ended their epoch.
    pub(super) fn holds(&self, order: &Order) -> bool {
        self.annals.holds(order)
    }

    /// Whether a height of the epoch that runs `order` holds it from then
    /// on, or ends the epoch by it.
    pub(super) fn takes(&self, order: &Order) -> bool {
        if let Order::Change(change) = order {
            return self.admits(change).is_ok();
        }
        let vouchers = self.config.vouchers();
        let whose = (vouchers.committee(), vouchers.domain());
        Annals::admits(order, whose, self.config.epoch())
    }

    /// The member's consent to `change`, which ends the epoch it sits
    /// in: one of the endorsements a [`ChangeCertificate`] needs.
    ///
    /// # Errors
    ///
    /// As [`Change::renews`]; [`Rejection::Unposted`] when the change
    /// names more members of the committee than may be faulty by a key
    /// they did not post in the heights; [`Rejection::OffCourse`] and
    /// [`Rejection::Unknown`] when the level cannot go on as it says, or to one
    /// that the member's release does not know; and [`Rejection::Stranger`] when
    /// the committee does not hold the member.
    pub fn endorse(&self, change: &Change) -> Result<Endorsement, Rejection> {
        let endorsement = self.sign(|domain| change.signed(domain))?;
        let committee = self.config.vouchers().committee();
        change.renews(committee, self.config.epoch())?;
        if let Some(turn) = change.turn() {
            let after = self.heading.turned(turn);
            let after = after.ok_or(Rejection::OffCourse(self.heading))?;
            let level = after.course().level();
            if !self.running.release().knows(level) {
                return Err(Rejection::Unknown(level));
            }
        }
        let mut unposted = change.committee().members().filter(|member| {
            let named = change.committee().key(*member);
            committee.key(*member).is_some() && named != self.annals.next(*member, Tenure::Next)
        });
        unposted
            .nth(committee.faults())
            .map_or(Ok(endorsement), |member| Err(Rejection::Unposted(member)))
    }

    /// `change` with each member of the committee of now that posted a key
    /// in the heights for the epoch after under that: what a member is to
    /// endorse, once enough posted theirs ([`Consent::endorse`]). `None`
    /// if two would share a key.
    ///
    /// `change` names each of the others by the key it votes with, or by
    /// one it said elsewhere: a member that lost its key posts none, as
    /// its blocks do not count.
    ///
    /// Unless `change` says how the level goes on, it goes up once every member
    /// of the next committee said along with its key that it knows the next one,
    /// so that none of them is left behind, unless the level is held.
    #[must_use]
    pub fn renewed(&self, change: &Change) -> Option<Change> {
        let next = self.renews(change.committee(), Tenure::Next)?;
        let turn = change.turn().or_else(|| self.raises(&next));
        let renewed = Change::new(change.epoch(), next, change.peers().clone())?;
        Some(match turn {
            Some(turn) => renewed.turning(turn),
            None => renewed,
        })
    }

    /// The turn to the next level, if that goes up by itself and every member of
    /// `next` said that it knows it.
    fn raises(&self, next: &Committee) -> Option<Turn> {
        let raise = Turn::Step(Step::Raise);
        let raised = self.heading.turned(raise)?;
        let level = raised.course().level();
        let knows = |member| {
            let posted = self.annals.posted(member, Tenure::Next);
            posted.is_some_and(|posted| posted.release().knows(level))
        };
        (self.heading.pace() == Pace::ByItself && next.members().all(knows)).then_some(raise)
    }

    /// The release that `member` said it runs, along with its key for the epoch
    /// after, if it posted one.
    #[must_use]
    pub fn runs(&self, member: NodeId) -> Option<Release> {
        self.annals
            .posted(member, Tenure::Next)
            .map(NextKey::release)
    }

    /// `next` with each member of the committee of now that posted a key in
    /// the heights for `tenure` under that. `None` if two would share a
    /// key.
    fn renews(&self, next: &Committee, tenure: Tenure) -> Option<Committee> {
        let committee = self.config.vouchers().committee();
        let members = next.members().filter_map(|member| {
            let sits = committee.key(member).is_some();
            let posted = self.annals.next(member, tenure).filter(|_| sits);
            let key = posted.or_else(|| next.key(member))?;
            Some((member, key.clone()))
        });
        Committee::new(members.collect()).ok()
    }

    /// Checks that `next` names each member of the committee of now by the
    /// key it posted in the heights for `tenure`, or, if it posted none, by
    /// the one it votes with: under that, it would have no vote in a new
    /// shard, whose keys are drawn for it alone.
    fn posted(&self, next: &Committee, tenure: Tenure) -> Result<(), Rejection> {
        let committee = self.config.vouchers().committee();
        let unposted = |member: &NodeId| {
            let now = committee.key(*member);
            let due = self.annals.next(*member, tenure).or(now);
            now.is_some() && next.key(*member) != due
        };
        let unposted = next.members().find(unposted);
        unposted.map_or(Ok(()), |member| Err(Rejection::Unposted(member)))
    }

    /// Whether the heights hold the member's own key for `tenure`.
    #[must_use]
    pub fn renewed_for(&self, tenure: Tenure) -> bool {
        self.annals.next(self.config.node(), tenure).is_some()
    }

    /// Whether the heights hold a key for `tenure` of every member of the
    /// committee.
    #[must_use]
    pub fn all_renewed_for(&self, tenure: Tenure) -> bool {
        let mut members = self.config.vouchers().committee().members();
        members.all(|member| self.annals.next(member, tenure).is_some())
    }

    /// The member's consent to `reshaping`: a change of the shard's span, or
    /// a shard founded beside it.
    ///
    /// # Errors
    ///
    /// Of a split or a founding, as [`Division::seats`], and [`Rejection::Unposted`] when
    /// it names a member by another key than the one it posted in the heights
    /// for the new shard, or than the one it votes with if it posted none.
    /// [`Rejection::Stranger`] when the committee does not hold the
    /// member.
    pub fn reshape(&self, reshaping: &Reshaping) -> Result<Endorsement, Rejection> {
        let endorsement = self.sign(|domain| reshaping.statement(domain))?;
        match reshaping {
            Reshaping::Split(division) => self.seats(division)?,
            Reshaping::Convey(_) => {}
            Reshaping::Found(founding) => self.founds(founding)?,
        }
        Ok(endorsement)
    }

    /// Checks that the committee of the member's epoch can make
    /// `change`.
    ///
    /// # Errors
    ///
    /// As [`ChangeCertificate::verify`], for the committee of its epoch.
    pub fn admits(&self, change: &ChangeCertificate) -> Result<(), Rejection> {
        change.verify(self.config.vouchers())
    }

    /// The member's signature on what `statement` makes of the domain
    /// of its epoch, as a member of that epoch's committee: its consent
    /// to an amendment of the shard's terms, among others.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when the committee does not hold the
    /// member.
    pub fn countersign(
        &self,
        statement: impl FnOnce(Domain) -> Vec<u8>,
    ) -> Result<(NodeId, Signature), Rejection> {
        let signed = self.sign(statement)?;
        Ok((signed.signer(), signed.signature().clone()))
    }

    /// The member's signature on what `statement` makes of the domain of
    /// its epoch, if it votes there.
    fn sign(&self, statement: impl FnOnce(Domain) -> Vec<u8>) -> Result<Endorsement, Rejection> {
        let signed = self.config.sign(statement);
        signed.ok_or_else(|| Rejection::Stranger(self.config.node()))
    }

    /// Checks that a quorum of the committee of the member's epoch
    /// signed `amendment`.
    ///
    /// # Errors
    ///
    /// As [`AmendmentCertificate::verify`], for that committee.
    pub fn amends(&self, amendment: &AmendmentCertificate) -> Result<(), Rejection> {
        amendment.verify(self.config.vouchers()).map(|_| ())
    }

    /// Whether the heights hold the member's own endorsement of
    /// `change`.
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.annals.endorses(self.config.node(), change)
    }

    /// Whether the heights hold the member's own endorsement of
    /// `reshaping`.
    #[must_use]
    pub fn reshapes(&self, reshaping: &Reshaping) -> bool {
        self.annals.reshapes(self.config.node(), reshaping)
    }

    /// Each split of `shard`, as it is, each handover of its keys and each
    /// shard to found beside it that a quorum of the committee endorsed in
    /// the heights, with their signatures: what the registry, or the
    /// directory, takes to record it.
    #[must_use]
    pub fn reshaped(&self, shard: &Shard) -> Vec<Consented> {
        let committee = self.config.vouchers().committee();
        self.annals.reshaped(committee, shard)
    }

    /// The split of `shard`, as it is, that the most members endorse
    /// in the heights, if any does, or else the one at `at`: with the keys
    /// the members posted in the heights for the new shard. `None` until
    /// enough did ([`Division::seats`]).
    #[must_use]
    pub fn division(&self, shard: &Shard, at: Vec<u8>) -> Option<Division> {
        let committee = self.config.vouchers().committee();
        let ours = || {
            let heirs = self.renews(committee, Tenure::Heir(shard.epoch()))?;
            Some(Division::new(shard.id(), shard.epoch(), at, heirs))
        };
        let sound = |division: &Division| self.seats(division).is_ok();
        let theirs = self.annals.division(shard, sound);
        theirs.or_else(|| ours().filter(sound))
    }

    /// Checks that `division` hands the new shard on to the members of the
    /// committee, each under a key it posted for that.
    fn seats(&self, division: &Division) -> Result<(), Rejection> {
        division.seats(self.config.vouchers().committee())?;
        self.posted(division.heirs(), Tenure::Heir(division.epoch()))
    }

    /// The founding of `shard` beside `beside`, which the member's shard is,
    /// as asked in `round`, that the most members endorse in the heights, or
    /// else one with the keys the members posted for it: as
    /// [`Consent::division`] tells of a split.
    #[must_use]
    pub fn founding(&self, (shard, beside): (ShardId, ShardId), round: u64) -> Option<Founding> {
        let committee = self.config.vouchers().committee();
        let ours = || {
            let heirs = self.renews(committee, Tenure::Founder(round))?;
            Some(Founding::new((shard, beside), round, heirs))
        };
        let sound = |founding: &Founding| {
            let asked = (founding.shard(), founding.beside(), founding.round());
            asked == (shard, beside, round) && self.founds(founding).is_ok()
        };
        let theirs = self.annals.founding(sound);
        theirs.or_else(|| ours().filter(sound))
    }

    /// Checks that `founding` hands the new shard to the members of the
    /// committee, as [`Consent::seats`] does of a split.
    fn founds(&self, founding: &Founding) -> Result<(), Rejection> {
        founding.seats(self.config.vouchers().committee())?;
        self.posted(founding.heirs(), Tenure::Founder(founding.round()))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Consents;
    use crate::dag::{Config, Given};
    use crate::fixture::{change_to, key, vouchers};
    use crate::order::Order;

    fn config(node: u64) -> Config {
        Config::new(NodeId::new(node), key(node), vouchers())
    }

    #[test]
    fn a_member_offers_the_change_a_quorum_consents_to_once() {
        let change = change_to(1, &[1, 2, 3]).change().clone();
        let own = config(1);
        let mut consents = Consents::default();
        for node in 1..=3 {
            assert_eq!(consents.urge(&own), None, "{node}");
            let endorsement = config(node).sign(|domain| change.signed(domain)).unwrap();
            let order = Order::Endorse(change.clone(), endorsement).encode();
            consents.note(&own, &order);
        }
        assert!(matches!(consents.urge(&own), Some(Given::Short(_))));
        assert_eq!(consents.urge(&own), None);
    }
}
