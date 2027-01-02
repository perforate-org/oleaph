//! A proposal to change a BFT shard's committee: the file its operators
//! pass around, endorse, and submit.
//!
//! ```text
//! # a comment
//! shard <id>
//! epoch <n>
//! level raise|lower|settle|hold|resume
//! member <id> <addr> <transport key> <vote key> <operator>
//! endorsement <id> <signature>
//! ```
//!
//! The `member` lines name the committee that decides the shard from
//! epoch `<n>` on, as a [charter](oleaph_charter)'s do, every member
//! afresh: one left out leaves. The epoch is the one after the epoch the
//! shard decides in now, which `committees` shows.
//!
//! A `level` line has the shard go on by another level, for which the lines must
//! name the epoch and every member too: `raise` tries the next one, `lower`
//! goes back to the one before, and `settle` keeps the one tried for good. `renew`
//! prints `level raise` once every member posted its key with a release that
//! knows the next level. After `hold`, or `lower`, it does not, until a `raise` or a
//! `resume`. Without the line the level stays.
//!
//! A member goes on under a new vote key: `renew <id>` on any member's
//! console has all of them post theirs through the shard's blocks, and
//! prints the `shard`, `epoch` and `member` lines under them, but for the
//! operators. Asked again, it shows those posted since. At most as many
//! members as may be faulty keep the key they vote with. A new member's is
//! the one `oleaph key <dir> --vote standby` prints on its node.
//!
//! Each member of the committee of today checks the proposal and endorses
//! it with `endorse <file>` on its node's console, which prints an
//! `endorsement` line to add to the file. Once the endorsements make a
//! quorum, any member submits it with `change <file>`. A change the
//! committee decides tells every node where the new members are; a new
//! member starts with the shard's charter and catches up from the others.
//!
//! The endorsements sign the proposal's shard, epoch, level and members, and
//! nothing else of the file: comments and the order of lines are free.

use std::collections::BTreeMap;

use oleaph_bft::{Change, ChangeCertificate, Endorsement, Epoch, Rejection, Unfit};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::Signature;
use oleaph_levels::Turn;
use oleaph_net::BftReplica;
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

use super::endorsement_line;
use oleaph_charter::{Form, Problem, Seats, read_lines, shard_line, turn_line};

/// A committee change and the endorsements gathered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    shard: ShardId,
    change: Change,
    endorsements: BTreeMap<NodeId, Signature>,
}

/// What is wrong with a proposal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProposalError {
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
    /// No line names the epoch.
    #[error("no `epoch <n>` line")]
    NoEpoch,
    /// The members make no committee: no line names one, or two vote
    /// with the same key.
    #[error("the members make no committee: {0}")]
    Committee(#[from] Unfit),
}

/// The lines of a proposal read so far.
#[derive(Default)]
struct Draft {
    shard: Option<ShardId>,
    epoch: Option<Epoch>,
    turn: Option<Turn>,
    seats: Seats,
    endorsements: BTreeMap<NodeId, Signature>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["shard", id] => shard_line(&mut self.shard, id),
            ["epoch", n] => {
                let n = n.parse().map_err(|_| Problem::Unreadable)?;
                match self.epoch.replace(Epoch::new(n)) {
                    Some(_) => Err(Problem::SecondEpoch),
                    None => Ok(()),
                }
            }
            ["level", word] => turn_line(&mut self.turn, word),
            ["member", fields @ ..] => self.seats.take(fields),
            ["endorsement", id, signature] => {
                endorsement_line(&mut self.endorsements, id, signature)
            }
            _ => Err(Problem::Unknown(Form::Proposal)),
        }
    }

    /// The proposal the lines make.
    fn finish(self) -> Result<Proposal, ProposalError> {
        let shard = self.shard.ok_or(ProposalError::NoShard)?;
        let epoch = self.epoch.ok_or(ProposalError::NoEpoch)?;
        let (committee, peers) = self.seats.finish()?;
        // The seats name every member's peer, and no one else's.
        let change =
            Change::new(epoch, committee, peers).ok_or(ProposalError::Committee(Unfit::Empty))?;
        let change = match self.turn {
            Some(turn) => change.turning(turn),
            None => change,
        };
        Ok(Proposal {
            shard,
            change,
            endorsements: self.endorsements,
        })
    }
}

impl Proposal {
    /// Reads a proposal.
    ///
    /// # Errors
    ///
    /// When `text` is not a valid proposal.
    pub fn parse(text: &str) -> Result<Self, ProposalError> {
        let mut draft = Draft::default();
        read_lines(text, |words| draft.line(words))
            .map_err(|(line, problem)| ProposalError::Line { line, problem })?;
        draft.finish()
    }

    /// The shard whose committee it changes.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The change it proposes.
    #[cfg(test)]
    const fn change(&self) -> &Change {
        &self.change
    }

    /// `replica`'s endorsement of the change, as the line that adds it to
    /// the proposal.
    ///
    /// # Errors
    ///
    /// As [`BftReplica::endorse`].
    pub fn endorse(&self, replica: &BftReplica) -> Result<String, Rejection> {
        replica
            .endorse(&self.change)
            .map(|endorsement| line(&endorsement))
    }

    /// The change with the endorsements the proposal holds, for the
    /// committee to check.
    #[must_use]
    pub fn certificate(self) -> ChangeCertificate {
        let endorsements = self
            .endorsements
            .into_iter()
            .map(|(signer, signature)| Endorsement::new(signer, signature));
        ChangeCertificate::new(self.change, endorsements)
    }
}

/// The proposal that hands the shard of `replica` on to the same members.
///
/// They go on under the keys they posted for the epoch after so far, and
/// the others under those they vote with. Its `member` lines lack the operators, whom
/// the shard does not know. `None` if two members would share a key.
#[must_use]
pub fn renewing(replica: &BftReplica) -> Option<String> {
    let (shard, epoch) = (replica.shard(), replica.epoch().next()?);
    let vouchers = replica.vouchers();
    let peers = replica.members();
    let peers = peers.peers().map(|(node, peer)| (node, peer.clone()));
    let same = Change::new(epoch, vouchers.committee().clone(), peers.collect())?;
    let next = replica.renewed(&same)?;
    let members = next.peers().iter().filter_map(|(node, peer)| {
        let vote = next.committee().key(*node)?;
        let (node, at, transport) = (node.get(), peer.addr(), peer.key());
        Some(format!("member {node} {at} {transport} {vote} <operator>"))
    });
    let head = [
        format!("shard {}", shard.id().get()),
        format!("epoch {}", epoch.get()),
    ];
    let level = next.turn().map(|turn| format!("level {turn}"));
    Some(
        head.into_iter()
            .chain(level)
            .chain(members)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The line that adds `endorsement` to a proposal.
fn line(endorsement: &Endorsement) -> String {
    super::endorsement(endorsement.signer(), endorsement.signature())
}

#[cfg(test)]
mod tests {
    use oleaph_bft::{ChangeCertificate, Endorsement, Epoch, Unfit};
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_levels::{Pace, Step, Turn};
    use oleaph_raft::NodeId;
    use oleaph_shard::ShardId;

    use super::{Proposal, ProposalError, line};
    use oleaph_charter::{Form, Problem};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Enrolment);
        format!("member {id} 127.0.0.1:700{id} {transport} {consensus} {operator}")
    }

    #[test]
    fn a_proposal_carries_its_endorsements_into_a_certificate() {
        let base = format!(
            "# node 2 joins\nshard 40\nepoch 1\n{}\n{}\n",
            member(1, "alice"),
            member(2, "bob")
        );
        let proposal = Proposal::parse(&base).unwrap();
        assert_eq!(proposal.shard(), ShardId::new(40), "shard");
        assert_eq!(proposal.change().epoch(), Epoch::new(1), "epoch");
        assert_eq!(proposal.change().committee().size(), 2, "members");
        assert_eq!(
            proposal.change().peers()[&NodeId::new(2)].addr().port(),
            7002,
            "where each is"
        );
        let unendorsed = proposal.clone().certificate();
        assert_eq!(
            unendorsed,
            ChangeCertificate::new(proposal.change().clone(), []),
            "none yet"
        );

        let key = secret(1).signing_key(KeyPurpose::Enrolment);
        let domain = oleaph_bft::Domain::new([3; 32]);
        let endorsement = Endorsement::sign(&key, domain, NodeId::new(1), proposal.change());
        let endorsed = Proposal::parse(&format!("{base}{}\n", line(&endorsement))).unwrap();
        assert_eq!(endorsed.change(), proposal.change(), "the same change");
        assert_eq!(
            endorsed.certificate(),
            ChangeCertificate::new(proposal.change().clone(), [endorsement]),
            "with the endorsement"
        );
    }

    #[test]
    fn a_proposal_may_have_the_shard_go_on_by_another_level() {
        let base = format!("shard 40\nepoch 1\n{}\n", member(1, "alice"));
        let stays = Proposal::parse(&base).unwrap();
        assert_eq!(stays.change().turn(), None, "without the line");
        for turn in [
            Turn::Step(Step::Raise),
            Turn::Step(Step::Lower),
            Turn::Step(Step::Settle),
            Turn::Pace(Pace::Held),
            Turn::Pace(Pace::ByItself),
        ] {
            let told = Proposal::parse(&format!("{base}level {turn}\n")).unwrap();
            assert_eq!(told.change(), &stays.change().clone().turning(turn));
        }
    }

    #[test]
    fn a_bad_proposal_says_what_is_wrong() {
        let line = |line, problem| Err(ProposalError::Line { line, problem });
        let signature = secret(1)
            .signing_key(KeyPurpose::Enrolment)
            .sign(b"message");
        let endorsement = format!("endorsement 1 {signature}");
        let cases = [
            ("epoch x".to_owned(), line(1, Problem::Unreadable)),
            ("epoch 1\nepoch 2".to_owned(), line(2, Problem::SecondEpoch)),
            ("level 2".to_owned(), line(1, Problem::Unreadable)),
            (
                "level raise\nlevel hold".to_owned(),
                line(2, Problem::SecondLevel),
            ),
            (
                "space 7 ledger".to_owned(),
                line(1, Problem::Unknown(Form::Proposal)),
            ),
            ("endorsement 1 x".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("endorsement x {signature}"),
                line(1, Problem::Unreadable),
            ),
            (
                format!("{endorsement}\n{endorsement}"),
                line(2, Problem::SameSigner(NodeId::new(1))),
            ),
            (
                format!("{}\n{}", member(1, "a"), member(2, "a")),
                line(2, Problem::SameOperator("a".to_owned())),
            ),
            (
                format!("epoch 1\n{}", member(1, "a")),
                Err(ProposalError::NoShard),
            ),
            (
                format!("shard 1\n{}", member(1, "a")),
                Err(ProposalError::NoEpoch),
            ),
            (
                "shard 1\nepoch 1".to_owned(),
                Err(ProposalError::Committee(Unfit::Empty)),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(Proposal::parse(&text), expected, "{text}");
        }
    }
}
