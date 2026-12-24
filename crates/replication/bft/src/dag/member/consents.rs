//! The members' consent to a change of the committee, and to a split
//! of the shard, as the heights of an epoch hold it.
//!
//! A member consents through the shard's blocks: its endorsement is a
//! command like any other, and every member that applied the same
//! heights holds the same endorsements. Once a quorum consents to one
//! change, each member offers the change with their signatures, and
//! the first that commits ends the epoch.

use std::io;

use oleaph_consensus::NodeId;
use oleaph_crypto::Signature;
use oleaph_shard::Shard;

use crate::committee::{
    Change, ChangeCertificate, Committee, Consented, Division, Domain, Endorsement, NextKey,
    Reshaping,
};
use crate::dag::{Config, Event, Given, Keyring};
use crate::order::Order;
use crate::rejection::Rejection;
use crate::replica::Annals;
use crate::replica::{AmendmentCertificate, Ledger, Snapshot, annals};

/// Each member's latest consent in the heights of an epoch, and the
/// change this member offered by it.
#[derive(Debug, Clone, Default)]
pub(super) struct Consents {
    annals: Annals,
    /// The order it offered last, a change with a quorum's consent, to
    /// offer it once.
    urged: Option<Vec<u8>>,
    /// The key for the epoch after that it offered, to offer it once.
    offered: Option<NextKey>,
}

impl Consents {
    /// What `state`, a state as a member keeps it, holds of them: none,
    /// if it does not read.
    pub(super) fn kept(state: &[u8]) -> Self {
        Self {
            annals: annals(state).unwrap_or_default(),
            urged: None,
            offered: None,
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

    /// What the member of `config` consents to, and what they hold of
    /// its committee's consent.
    pub(super) const fn of<'member>(&'member self, config: &'member Config) -> Consent<'member> {
        Consent {
            config,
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
    pub(super) fn urge(&mut self, config: &Config) -> Option<Event> {
        let made = self.annals.endorsed(config.vouchers().committee())?;
        let order = Order::Change(made).encode();
        if self.urged.as_ref() == Some(&order) {
            return None;
        }
        self.urged = Some(order.clone());
        Given::new(order).ok().map(Event::given)
    }

    /// The member's key for the epoch after, for it to give its consensus
    /// as a client would, once a height holds another member's and none
    /// holds its own, if it has not given it yet.
    ///
    /// # Errors
    ///
    /// When `keyring` cannot draw or keep the key.
    pub(super) fn renew(
        &mut self,
        config: &Config,
        keyring: &mut Keyring,
    ) -> io::Result<Option<Event>> {
        let posted = self.annals.next(config.node()).is_some();
        if posted || self.offered.is_some() || !self.annals.renewing() {
            return Ok(None);
        }
        self.offered = renewal(config, keyring)?;
        let order = self.offered.clone().map(|next| Order::Next(next).encode());
        Ok(order
            .and_then(|order| Given::new(order).ok())
            .map(Event::given))
    }
}

/// The key the member of `config` votes with in the epoch after, from
/// `keyring`, signed with the one it votes with now, if it votes.
///
/// # Errors
///
/// When `keyring` cannot draw or keep it.
pub(super) fn renewal(config: &Config, keyring: &mut Keyring) -> io::Result<Option<NextKey>> {
    let Some(now) = config.key() else {
        return Ok(None);
    };
    let domain = config.vouchers().domain();
    let next = keyring.next()?;
    Ok(Some(NextKey::sign(now, domain, config.node(), &next)))
}

/// What a member consents to, and what the heights it applied in its
/// epoch hold of the committee's consent.
#[derive(Debug, Clone, Copy)]
pub struct Consent<'member> {
    config: &'member Config,
    annals: &'member Annals,
}

impl Consent<'_> {
    /// The member's consent to `change`, which ends the epoch it sits
    /// in: one of the endorsements a [`ChangeCertificate`] needs.
    ///
    /// # Errors
    ///
    /// As [`Change::renews`]; [`Rejection::Unposted`] when the change
    /// names a key for a member of the committee that it neither votes
    /// with nor posted in the heights; and [`Rejection::Stranger`] when
    /// the committee does not hold the member.
    pub fn endorse(&self, change: &Change) -> Result<Endorsement, Rejection> {
        let endorsement = self.sign(|domain| change.signed(domain))?;
        let committee = self.config.vouchers().committee();
        change.renews(committee, self.config.epoch())?;
        let unposted = |member: &NodeId| {
            let named = change.committee().key(*member);
            let now = committee.key(*member);
            now.is_some() && named != now && named != self.annals.next(*member)
        };
        if let Some(member) = change.committee().members().find(unposted) {
            return Err(Rejection::Unposted(member));
        }
        Ok(endorsement)
    }

    /// `change` with each member of the committee of now under the key it
    /// posted in the heights for the epoch after, or, if it posted none,
    /// under the one it votes with: what a member is to endorse, once
    /// enough posted theirs ([`Change::renews`]). `None` if two would
    /// share a key.
    #[must_use]
    pub fn renewed(&self, change: &Change) -> Option<Change> {
        let committee = self.config.vouchers().committee();
        let members = change.committee().members().filter_map(|member| {
            let now = committee.key(member);
            let kept = now.and_then(|now| self.annals.next(member).or(Some(now)));
            let key = kept.or_else(|| change.committee().key(member))?;
            Some((member, key.clone()))
        });
        let next = Committee::new(members.collect()).ok()?;
        Change::new(change.epoch(), next, change.peers().clone())
    }

    /// Whether the heights hold the member's own key for the epoch after.
    #[must_use]
    pub fn posted(&self) -> bool {
        self.annals.next(self.config.node()).is_some()
    }

    /// The member's consent to `reshaping`, a change of the shard's span.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when the committee does not hold the
    /// member.
    pub fn reshape(&self, reshaping: &Reshaping) -> Result<Endorsement, Rejection> {
        self.sign(|domain| reshaping.statement(domain))
    }

    /// Checks that the committee of the member's epoch can make
    /// `change`.
    ///
    /// # Errors
    ///
    /// As [`ChangeCertificate::verify`], for the committee of its epoch.
    pub fn admits(&self, change: &ChangeCertificate) -> Result<(), Rejection> {
        let vouchers = self.config.vouchers();
        change.verify(vouchers.committee(), vouchers.domain(), self.config.epoch())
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
    /// `change` as its latest.
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.annals.endorses(self.config.node(), change)
    }

    /// Whether the heights hold the member's own endorsement of
    /// `reshaping` as its latest of a split, or of a handover, whichever
    /// it is.
    #[must_use]
    pub fn reshapes(&self, reshaping: &Reshaping) -> bool {
        self.annals.reshapes(self.config.node(), reshaping)
    }

    /// The split of `shard`, as it is, and the handover of its keys that
    /// a quorum of the committee endorsed in the heights, if any, each
    /// with their signatures: what the registry takes to record it.
    #[must_use]
    pub fn reshaped(&self, shard: &Shard) -> Vec<Consented> {
        let committee = self.config.vouchers().committee();
        self.annals.reshaped(committee, shard)
    }

    /// The split of `shard`, as it is, that the most members endorse
    /// in the heights, if any does.
    #[must_use]
    pub fn division(&self, shard: &Shard) -> Option<Division> {
        self.annals.division(shard)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Consents;
    use crate::dag::{Config, Event};
    use crate::fixture::{change_to, key, vouchers};
    use crate::order::Order;
    use crate::view::Epoch;

    fn config(node: u64) -> Config {
        Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST)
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
        assert!(matches!(consents.urge(&own), Some(Event::Given(_))));
        assert_eq!(consents.urge(&own), None);
    }
}
