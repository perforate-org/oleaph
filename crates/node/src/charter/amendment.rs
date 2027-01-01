//! An amendment to a BFT shard's terms: the file its operators pass
//! around, consent to, and submit, as they do a
//! [proposal](crate::charter::proposal).
//!
//! ```text
//! # a comment
//! shard <id>
//! serial <n>
//! prove | mix <space id> | peer <shard id> <space id> <epoch> <domain>
//!   | follow <registry id>
//!   | feed <operator> <space id> <start>..[<end>]
//!   | unfeed <operator> <space id>
//!   | control <principal> | relinquish <principal>
//!   | replace <shard id> <shard id> <domain>
//! voter <id> <vote key>
//! endorsement <id> <signature>
//! ```
//!
//! The serial is the one of the terms it amends, as `terms` shows them,
//! and the amendment makes one setting:
//!
//! - `prove`: decide the shard's parts of transactions across shards on
//!   proven grounds alone. A charter starts the shard so.
//! - `mix <space id>`: take the coordinator's word for transactions
//!   decided in that space, a crash fault tolerant one that `mix` on
//!   the console let the shard's space share transactions with. Its
//!   shards prove nothing, so the shard is only as safe as they are there.
//! - `peer <shard id> <space id> <epoch> <domain>`: believe the proofs
//!   of that shard, which holds keys of that space, signed in that domain
//!   by the committee the `voter` lines name, which decides that epoch, in
//!   place of any it believed of it.
//!   `vouchers` on a console of one of its members prints these lines; take
//!   a new peer line when its committee changes.
//! - `follow <registry id>`: from now on, believe and take the word of
//!   whom the registry that shard keeps lists, at the latest version its
//!   proofs show: `list <shard>` on the console offers them. The terms
//!   must believe the registry's committee already, by a `peer` line.
//! - `feed <operator> <space id> <start>..[<end>]`: let that operator
//!   import the keys of that crash fault tolerant space into the span,
//!   in place of any span it fed from the space. The shard takes the
//!   keys on the operator's word.
//! - `unfeed <operator> <space id>`: take that feed away. Imports it
//!   let open before still seal or drop.
//! - `control <principal>`: let that principal control the shard's apps:
//!   change what is installed, and who may write besides them.
//! - `relinquish <principal>`: take that control away. Without a
//!   controller, what is installed stays as it is.
//! - `replace <shard id> <shard id> <domain>`: of a directory. The first shard is
//!   gone for good, and the second, which was started from an archive of it
//!   and signs in that domain, goes on in place of it: the directory leads the
//!   spaces that were there on to that. Who consents to this checks first that
//!   the charter of the second starts it from what an archive held: the line
//!   `restored` that `oleaph rewind` prints.
//!
//! Each member of the committee of today checks the amendment and
//! consents to it with `consent <file>`, which prints an `endorsement`
//! line to add to the file. Once the endorsements make a quorum, any
//! member submits it with `amend <file>`.

use std::collections::BTreeMap;

use oleaph_bft::{
    Amendment, AmendmentCertificate, Committee, Domain, Epoch, Feed, Heir, Setting, Unfit, Vouchers,
};
use oleaph_crypto::{Principal, Signature, VerifyingKey};
use oleaph_net::BftReplica;
use oleaph_raft::NodeId;
use oleaph_shard::{ShardId, SpaceId};

use super::{endorsement, endorsement_line};
use crate::args::{key, span};
use oleaph_charter::{Form, Problem, read_lines, shard_line};

/// An amendment and the endorsements gathered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmendmentFile {
    shard: ShardId,
    amendment: Amendment,
    endorsements: BTreeMap<NodeId, Signature>,
}

/// What is wrong with an amendment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AmendmentError {
    /// One line is wrong.
    #[error("line {line}: {problem}")]
    Line {
        /// Its number, from 1.
        line: usize,
        /// What is wrong with it.
        problem: Problem,
    },
    /// No line names the shard.
    #[error("no `shard <id>` line")]
    NoShard,
    /// No line names the serial.
    #[error("no `serial <n>` line")]
    NoSerial,
    /// No line makes a setting.
    #[error(
        "no `prove`, `mix`, `peer`, `follow`, `feed`, `control`, `relinquish` or `replace` line"
    )]
    NoSetting,
    /// `voter` lines without the `peer` line they belong to.
    #[error("`voter` lines name a peer's committee, with a `peer` line")]
    Voters,
    /// The voters make no committee.
    #[error("the voters make no committee: {0}")]
    Committee(#[from] Unfit),
}

/// What a setting line names, before the voters of a peer are read.
#[derive(Debug, Clone)]
enum Named {
    Prove,
    Mix(SpaceId),
    Peer(ShardId, SpaceId, Epoch, Domain),
    Follow(ShardId),
    Feed(Feed),
    Control(Principal),
    Relinquish(Principal),
    Replace(ShardId, Heir),
}

/// The lines of an amendment read so far.
#[derive(Default)]
struct Draft {
    shard: Option<ShardId>,
    serial: Option<u64>,
    setting: Option<Named>,
    voters: BTreeMap<NodeId, VerifyingKey>,
    endorsements: BTreeMap<NodeId, Signature>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["shard", id] => shard_line(&mut self.shard, id),
            ["serial", n] => {
                let n = n.parse().map_err(|_| Problem::Unreadable)?;
                match self.serial.replace(n) {
                    Some(_) => Err(Problem::SecondSerial),
                    None => Ok(()),
                }
            }
            ["prove"] => self.set(Named::Prove),
            ["mix", id] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                self.set(Named::Mix(SpaceId::new(id)))
            }
            ["peer", id, space, epoch, domain] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                let space = space.parse().map_err(|_| Problem::Unreadable)?;
                let epoch = epoch.parse().map_err(|_| Problem::Unreadable)?;
                let domain = Domain::parse(domain).map_err(|_| Problem::Unreadable)?;
                self.set(Named::Peer(
                    ShardId::new(id),
                    SpaceId::new(space),
                    Epoch::new(epoch),
                    domain,
                ))
            }
            ["follow", id] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                self.set(Named::Follow(ShardId::new(id)))
            }
            ["feed", operator, id, keys] => {
                let (Ok(operator), Ok(id), Some(keys)) =
                    (operator.parse::<Principal>(), id.parse(), span(keys))
                else {
                    return Err(Problem::Unreadable);
                };
                self.set(Named::Feed(Feed::new(operator, SpaceId::new(id), keys)))
            }
            ["unfeed", operator, id] => {
                let (Ok(operator), Ok(id)) = (operator.parse::<Principal>(), id.parse()) else {
                    return Err(Problem::Unreadable);
                };
                self.set(Named::Feed(Feed::withdrawn(operator, SpaceId::new(id))))
            }
            ["control", principal] => {
                let principal = principal.parse().map_err(|_| Problem::Unreadable)?;
                self.set(Named::Control(principal))
            }
            ["relinquish", principal] => {
                let principal = principal.parse().map_err(|_| Problem::Unreadable)?;
                self.set(Named::Relinquish(principal))
            }
            ["replace", id, heir, domain] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                let heir = heir.parse().map_err(|_| Problem::Unreadable)?;
                let domain = Domain::parse(domain).map_err(|_| Problem::Unreadable)?;
                let heir = Heir::new(ShardId::new(heir), domain);
                self.set(Named::Replace(ShardId::new(id), heir))
            }
            ["voter", id, public] => {
                let (Some(node), Some(public)) = (id.parse().ok(), key(public)) else {
                    return Err(Problem::Unreadable);
                };
                match self.voters.insert(node, public.into_key()) {
                    Some(_) => Err(Problem::SameNode(node)),
                    None => Ok(()),
                }
            }
            ["endorsement", id, signature] => {
                endorsement_line(&mut self.endorsements, id, signature)
            }
            _ => Err(Problem::Unknown(Form::Amendment)),
        }
    }

    /// Takes the setting a line names, which no line named before.
    fn set(&mut self, named: Named) -> Result<(), Problem> {
        match self.setting.replace(named) {
            Some(_) => Err(Problem::SecondSetting),
            None => Ok(()),
        }
    }

    /// The amendment the lines make.
    fn finish(self) -> Result<AmendmentFile, AmendmentError> {
        let shard = self.shard.ok_or(AmendmentError::NoShard)?;
        let serial = self.serial.ok_or(AmendmentError::NoSerial)?;
        let setting = match self.setting.ok_or(AmendmentError::NoSetting)? {
            Named::Peer(peer, space, epoch, domain) => Setting::Peer(
                peer,
                space,
                Vouchers::new(epoch, Committee::new(self.voters)?, domain),
            ),
            Named::Prove
            | Named::Mix(_)
            | Named::Follow(_)
            | Named::Feed(_)
            | Named::Control(_)
            | Named::Relinquish(_)
            | Named::Replace(..)
                if !self.voters.is_empty() =>
            {
                return Err(AmendmentError::Voters);
            }
            Named::Prove => Setting::Prove,
            Named::Mix(space) => Setting::Mix(space),
            Named::Follow(registry) => Setting::Follow(registry),
            Named::Feed(feed) => Setting::Feed(feed),
            Named::Control(principal) => Setting::Control(principal),
            Named::Relinquish(principal) => Setting::Relinquish(principal),
            Named::Replace(gone, heir) => Setting::Replace(gone, heir),
        };
        Ok(AmendmentFile {
            shard,
            amendment: Amendment::new(serial, setting),
            endorsements: self.endorsements,
        })
    }
}

impl AmendmentFile {
    /// Reads an amendment.
    ///
    /// # Errors
    ///
    /// When `text` is not a valid amendment.
    pub fn parse(text: &str) -> Result<Self, AmendmentError> {
        let mut draft = Draft::default();
        read_lines(text, |words| draft.line(words))
            .map_err(|(line, problem)| AmendmentError::Line { line, problem })?;
        draft.finish()
    }

    /// The shard whose terms it amends.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// `replica`'s consent to the amendment, as the line that adds it to
    /// the file.
    ///
    /// # Errors
    ///
    /// As [`BftReplica::consent`].
    pub fn consent(&self, replica: &BftReplica) -> Result<String, oleaph_bft::Rejection> {
        replica
            .consent(&self.amendment)
            .map(|(signer, signature)| endorsement(signer, &signature))
    }

    /// The amendment with the endorsements the file holds, for the
    /// committee to check.
    #[must_use]
    pub fn certificate(self) -> AmendmentCertificate {
        AmendmentCertificate::new(self.amendment, self.endorsements)
    }
}

/// The lines that make `shard`, which holds keys of `space` and whose
/// committee and domain are `vouchers`, a peer in an amendment to another
/// shard's terms.
#[must_use]
pub fn peer_lines((shard, space): (ShardId, SpaceId), vouchers: &Vouchers) -> String {
    let committee = vouchers.committee();
    let voters = committee.members().filter_map(|node| {
        committee
            .key(node)
            .map(|public| format!("\nvoter {} {public}", node.get()))
    });
    let peer = format!(
        "peer {} {} {} {}",
        shard.get(),
        space.get(),
        vouchers.epoch().get(),
        vouchers.domain()
    );
    std::iter::once(peer).chain(voters).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_bft::{
        Amendment, AmendmentCertificate, Committee, Domain, Epoch, Feed, Heir, Setting, Unfit,
        Vouchers,
    };
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_raft::NodeId;
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::{End, Span};

    use super::super::endorsement;
    use super::{AmendmentError, AmendmentFile, peer_lines};
    use oleaph_charter::{Form, Problem};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    fn vouchers() -> Vouchers {
        let voters = [1, 2].map(|id| {
            (
                NodeId::new(u64::from(id)),
                secret(id).public_key(KeyPurpose::Enrolment),
            )
        });
        let committee = Committee::new(BTreeMap::from(voters)).unwrap();
        Vouchers::new(Epoch::FIRST, committee, Domain::new([9; 32]))
    }

    #[test]
    fn an_amendment_carries_its_endorsements_into_a_certificate() {
        let base = "# take the default space's word\nshard 40\nserial 1\nmix 0\n";
        let file = AmendmentFile::parse(base).unwrap();
        assert_eq!(file.shard(), ShardId::new(40), "shard");
        let amendment = Amendment::new(1, Setting::Mix(SpaceId::DEFAULT));
        assert_eq!(
            file.certificate(),
            AmendmentCertificate::new(amendment.clone(), []),
            "none yet"
        );
        let signature = secret(1)
            .signing_key(KeyPurpose::Enrolment)
            .sign(b"amendment");
        let line = endorsement(NodeId::new(1), &signature);
        let endorsed = AmendmentFile::parse(&format!("{base}{line}\n")).unwrap();
        assert_eq!(
            endorsed.certificate(),
            AmendmentCertificate::new(amendment, [(NodeId::new(1), signature)]),
            "with the endorsement"
        );
        let prove = AmendmentFile::parse("shard 40\nserial 0\nprove").unwrap();
        assert_eq!(
            prove.certificate(),
            AmendmentCertificate::new(Amendment::new(0, Setting::Prove), []),
            "prove"
        );
        let follow = AmendmentFile::parse("shard 40\nserial 2\nfollow 90").unwrap();
        assert_eq!(
            follow.certificate(),
            AmendmentCertificate::new(Amendment::new(2, Setting::Follow(ShardId::new(90))), []),
            "follow"
        );
        let operator = Principal::of(&secret(3).public_key(KeyPurpose::Caller));
        let parsed = AmendmentFile::parse(&format!("shard 40\nserial 3\nfeed {operator} 5 a..m"));
        let keys = Span::new("a", End::Before(b"m".to_vec())).unwrap();
        let expected = Feed::new(operator, SpaceId::new(5), keys);
        assert_eq!(
            parsed.unwrap().certificate(),
            AmendmentCertificate::new(Amendment::new(3, Setting::Feed(expected)), []),
            "feed"
        );
        let unfeed = AmendmentFile::parse(&format!("shard 40\nserial 4\nunfeed {operator} 5"));
        let withdrawn = Feed::withdrawn(operator, SpaceId::new(5));
        assert_eq!(
            unfeed.unwrap().certificate(),
            AmendmentCertificate::new(Amendment::new(4, Setting::Feed(withdrawn)), []),
            "unfeed"
        );
        let domain = "09".repeat(32);
        let replace = AmendmentFile::parse(&format!("shard 90\nserial 6\nreplace 91 93 {domain}"));
        let heir = Heir::new(ShardId::new(93), Domain::new([9; 32]));
        let replaced = Setting::Replace(ShardId::new(91), heir);
        assert_eq!(
            replace.unwrap().certificate(),
            AmendmentCertificate::new(Amendment::new(6, replaced), []),
            "replace"
        );
        let controls = [
            ("control", Setting::Control(operator)),
            ("relinquish", Setting::Relinquish(operator)),
        ];
        for (word, setting) in controls {
            let text = format!("shard 40\nserial 5\n{word} {operator}");
            assert_eq!(
                AmendmentFile::parse(&text).unwrap().certificate(),
                AmendmentCertificate::new(Amendment::new(5, setting), []),
                "{word}"
            );
        }
    }

    #[test]
    fn a_peer_reads_as_its_member_prints_it() {
        let lines = peer_lines((ShardId::new(41), SpaceId::new(8)), &vouchers());
        assert_eq!(lines.lines().count(), 3, "the peer and each voter");
        let file = AmendmentFile::parse(&format!("shard 40\nserial 2\n{lines}")).unwrap();
        assert_eq!(
            file.certificate(),
            AmendmentCertificate::new(
                Amendment::new(
                    2,
                    Setting::Peer(ShardId::new(41), SpaceId::new(8), vouchers())
                ),
                []
            ),
            "the same committee and domain"
        );
    }

    #[test]
    fn a_bad_amendment_says_what_is_wrong() {
        let line = |line, problem| Err(AmendmentError::Line { line, problem });
        let peer = peer_lines((ShardId::new(41), SpaceId::new(8)), &vouchers());
        let voter = peer.lines().nth(1).unwrap().to_owned();
        let domain = "09".repeat(32);
        let operator = Principal::of(&secret(3).public_key(KeyPurpose::Caller));
        let cases = [
            ("serial x".to_owned(), line(1, Problem::Unreadable)),
            (
                "serial 1\nserial 2".to_owned(),
                line(2, Problem::SecondSerial),
            ),
            ("prove\nmix 0".to_owned(), line(2, Problem::SecondSetting)),
            ("mix x".to_owned(), line(1, Problem::Unreadable)),
            (format!("peer x 8 0 {domain}"), line(1, Problem::Unreadable)),
            ("peer 41 8 0 ab".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("peer 41 8 x {domain}"),
                line(1, Problem::Unreadable),
            ),
            ("voter 1 x".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("{voter}\n{voter}"),
                line(2, Problem::SameNode(NodeId::new(1))),
            ),
            (
                "epoch 1".to_owned(),
                line(1, Problem::Unknown(Form::Amendment)),
            ),
            ("serial 1\nprove".to_owned(), Err(AmendmentError::NoShard)),
            ("shard 40\nprove".to_owned(), Err(AmendmentError::NoSerial)),
            (
                "shard 40\nserial 1".to_owned(),
                Err(AmendmentError::NoSetting),
            ),
            (
                format!("shard 40\nserial 1\nprove\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                format!("shard 40\nserial 1\nmix 0\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                format!("shard 40\nserial 1\nfollow 90\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                "shard 40\nserial 1\nfollow x".to_owned(),
                line(3, Problem::Unreadable),
            ),
            ("feed x 5 a..m".to_owned(), line(1, Problem::Unreadable)),
            ("control x".to_owned(), line(1, Problem::Unreadable)),
            ("relinquish x".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("replace x 93 {domain}"),
                line(1, Problem::Unreadable),
            ),
            (
                format!("replace 91 x {domain}"),
                line(1, Problem::Unreadable),
            ),
            ("replace 91 93 ab".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("shard 90\nserial 1\nreplace 91 93 {domain}\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                format!("shard 40\nserial 1\ncontrol {operator}\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                format!("feed {operator} x a..m"),
                line(1, Problem::Unreadable),
            ),
            (
                format!("feed {operator} 5 m..a"),
                line(1, Problem::Unreadable),
            ),
            (
                format!("shard 40\nserial 1\nfeed {operator} 5 a..\n{voter}"),
                Err(AmendmentError::Voters),
            ),
            (
                format!("shard 40\nserial 1\npeer 41 8 0 {domain}"),
                Err(AmendmentError::Committee(Unfit::Empty)),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(AmendmentFile::parse(&text), expected, "{text}");
        }
    }
}
