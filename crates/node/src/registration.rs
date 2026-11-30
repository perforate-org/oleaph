//! A registration in the global meta shard's registry: the file the
//! operators of a BFT shard pass around, sign, and submit, so that every
//! shard that follows the registry learns its committee.
//!
//! ```text
//! # a comment
//! registry <id>
//! shard <id>
//! epoch <n>
//! member <id> <addr> <transport key> <consensus key> <operator>
//! endorsement <id> <signature>
//! vouch <id> <signature>
//! ```
//!
//! `registry` names the shard that keeps the registry, one whose charter
//! has a `registry` line. The `member` lines name the shard's committee
//! as its [charter](crate::charter) or a [proposal](crate::proposal) does.
//!
//! Without an `epoch` line, or with `epoch 0`, it charters the shard in
//! the registry, with the members of its charter. It needs a quorum of
//! the shard's first committee, whose `endorsement` lines sign it in the
//! shard's domain, and a quorum of the registry's committee of today,
//! whose `vouch` lines sign it in the registry's: the registry vouches
//! for the shard to everyone who follows it.
//!
//! With `epoch <n>` after the first, it records the shard's committee
//! change to the members, as the proposal that made it names them: the
//! proposal's `endorsement` lines, by the committee before, are all it
//! needs.
//!
//! Each member checks the file and signs it with `vouch <file>` on its
//! node's console, which prints the lines it signs, if any, to add to the
//! file: an `endorsement` from a member of the shard's committee, a
//! `vouch` from a member of the registry's. Once they make the quorums,
//! any member of the registry submits it with `register <file>`.

use std::collections::BTreeMap;

use oleaph_bft::{Change, ChangeCertificate, Endorsement, Epoch, Rejection, Signatures, Unfit};
use oleaph_crypto::Signature;
use oleaph_meta::global::{Charter, CharterCertificate, Mutation};
use oleaph_net::BftReplica;
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

use crate::charter::{Form, Problem, Seats, endorsement, endorsement_line, read_lines, shard_line};

/// A registration and the signatures gathered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    registry: ShardId,
    shard: ShardId,
    entry: Entry,
    endorsements: BTreeMap<NodeId, Signature>,
}

/// What a registration records.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// A new shard, vouched for by the registry's committee.
    Charter {
        charter: Charter,
        vouches: BTreeMap<NodeId, Signature>,
    },
    /// A committee change.
    Change(Change),
}

/// What is wrong with a registration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegistrationError {
    /// One line is wrong.
    #[error("line {line}: {problem}")]
    Line {
        /// Its number, from 1.
        line: usize,
        /// What is wrong with it.
        problem: Problem,
    },
    /// No line names the registry.
    #[error("no `registry <id>` line")]
    NoRegistry,
    /// No line names the shard.
    #[error("no `shard <id>` line")]
    NoShard,
    /// A committee change with `vouch` lines, which only a charter takes.
    #[error("a committee change takes no `vouch` lines")]
    Vouched,
    /// The members make no committee: no line names one, or two vote
    /// with the same key.
    #[error("the members make no committee: {0}")]
    Committee(#[from] Unfit),
}

/// The lines of a registration read so far.
#[derive(Default)]
struct Draft {
    registry: Option<ShardId>,
    shard: Option<ShardId>,
    epoch: Option<Epoch>,
    seats: Seats,
    endorsements: BTreeMap<NodeId, Signature>,
    vouches: BTreeMap<NodeId, Signature>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["registry", id] => shard_line(&mut self.registry, id),
            ["shard", id] => shard_line(&mut self.shard, id),
            ["epoch", n] => {
                let n = n.parse().map_err(|_| Problem::Unreadable)?;
                match self.epoch.replace(Epoch::new(n)) {
                    Some(_) => Err(Problem::SecondEpoch),
                    None => Ok(()),
                }
            }
            ["member", fields @ ..] => self.seats.take(fields),
            ["endorsement", id, signature] => {
                endorsement_line(&mut self.endorsements, id, signature)
            }
            ["vouch", id, signature] => endorsement_line(&mut self.vouches, id, signature),
            _ => Err(Problem::Unknown(Form::Registration)),
        }
    }

    /// The registration the lines make.
    fn finish(self) -> Result<Registration, RegistrationError> {
        let registry = self.registry.ok_or(RegistrationError::NoRegistry)?;
        let shard = self.shard.ok_or(RegistrationError::NoShard)?;
        let epoch = self.epoch.unwrap_or(Epoch::FIRST);
        let (committee, peers) = self.seats.finish()?;
        // The seats name every member's peer, and no one else's.
        let change = Change::new(epoch, committee, peers)
            .ok_or(RegistrationError::Committee(Unfit::Empty))?;
        let entry = match Charter::new(shard, change.clone()) {
            Some(charter) => Entry::Charter {
                charter,
                vouches: self.vouches,
            },
            None if self.vouches.is_empty() => Entry::Change(change),
            None => return Err(RegistrationError::Vouched),
        };
        Ok(Registration {
            registry,
            shard,
            entry,
            endorsements: self.endorsements,
        })
    }
}

impl Registration {
    /// Reads a registration.
    ///
    /// # Errors
    ///
    /// When `text` is not a valid registration.
    pub fn parse(text: &str) -> Result<Self, RegistrationError> {
        let mut draft = Draft::default();
        read_lines(text, |words| draft.line(words))
            .map_err(|(line, problem)| RegistrationError::Line { line, problem })?;
        draft.finish()
    }

    /// The shard that keeps the registry.
    #[must_use]
    pub const fn registry(&self) -> ShardId {
        self.registry
    }

    /// The shard it registers.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The `endorsement` line of `replica`, a replica of the shard it
    /// registers: its consent as a member of the shard's committee.
    ///
    /// # Errors
    ///
    /// When the replica is not a member of the committee of the epoch it
    /// decides in.
    pub fn endorse(&self, replica: &BftReplica) -> Result<String, Rejection> {
        match &self.entry {
            Entry::Charter { charter, .. } => replica
                .countersign(|domain| charter.statement(domain))
                .map(|(signer, signature)| endorsement(signer, &signature)),
            Entry::Change(change) => replica
                .endorse(change)
                .map(|endorsed| endorsement(endorsed.signer(), endorsed.signature())),
        }
    }

    /// The `vouch` line of `replica`, a replica of the registry: its
    /// consent as a member of the registry's committee, which a charter
    /// needs and a committee change does not.
    ///
    /// # Errors
    ///
    /// When the replica is not a member of the committee of the epoch it
    /// decides in.
    pub fn vouch(&self, replica: &BftReplica) -> Option<Result<String, Rejection>> {
        let Entry::Charter { charter, .. } = &self.entry else {
            return None;
        };
        Some(
            replica
                .countersign(|domain| charter.statement(domain))
                .map(|(signer, signature)| vouch(signer, &signature)),
        )
    }

    /// The mutation it makes, with the signatures it holds, for the
    /// registry to check.
    #[must_use]
    pub fn mutation(self) -> Mutation {
        let endorsements = self.endorsements;
        match self.entry {
            Entry::Charter { charter, vouches } => Mutation::Charter(CharterCertificate::new(
                charter,
                Signatures::new(vouches),
                Signatures::new(endorsements),
            )),
            Entry::Change(change) => Mutation::Change {
                shard: self.shard,
                certificate: ChangeCertificate::new(
                    change,
                    endorsements
                        .into_iter()
                        .map(|(signer, signature)| Endorsement::new(signer, signature)),
                ),
            },
        }
    }
}

/// The line that adds `signer`'s vouch `signature` to a registration.
fn vouch(signer: NodeId, signature: &Signature) -> String {
    format!("vouch {} {signature}", signer.get())
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Epoch;
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_meta::global::Mutation;
    use oleaph_shard::ShardId;

    use super::{Registration, RegistrationError, vouch};
    use crate::charter::{Form, Problem};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Consensus);
        format!("member {id} 127.0.0.1:700{id} {transport} {consensus} {operator}")
    }

    /// A signature line of `kind` by node `id`.
    fn signed(kind: &str, id: u8) -> String {
        let signature = secret(id).signing_key(KeyPurpose::Consensus).sign(b"x");
        format!("{kind} {id} {signature}")
    }

    #[test]
    fn a_registration_without_an_epoch_charters_its_shard() {
        let text = format!(
            "# shard forty\nregistry 90\nshard 40\n{}\n{}\n{}\n{}\n",
            member(1, "alice"),
            member(2, "bob"),
            signed("endorsement", 1),
            signed("vouch", 3)
        );
        let registration = Registration::parse(&text).unwrap();
        assert_eq!(registration.registry(), ShardId::new(90), "registry");
        assert_eq!(registration.shard(), ShardId::new(40), "shard");
        let Mutation::Charter(certificate) = registration.mutation() else {
            panic!("a charter")
        };
        assert_eq!(certificate.charter().shard(), ShardId::new(40), "its shard");
        assert_eq!(
            certificate.charter().first().committee().size(),
            2,
            "its members"
        );
        assert_ne!(
            certificate.by_meta(),
            certificate.by_members(),
            "each side's signatures"
        );
        let zero = text.replace("shard 40\n", "shard 40\nepoch 0\n");
        assert!(
            matches!(
                Registration::parse(&zero).unwrap().mutation(),
                Mutation::Charter(_)
            ),
            "epoch 0 is the charter's"
        );
    }

    #[test]
    fn a_registration_with_a_later_epoch_records_a_change() {
        let text = format!(
            "registry 90\nshard 40\nepoch 2\n{}\n{}\n",
            member(1, "alice"),
            signed("endorsement", 1)
        );
        let Mutation::Change { shard, certificate } =
            Registration::parse(&text).unwrap().mutation()
        else {
            panic!("a change")
        };
        assert_eq!(shard, ShardId::new(40), "its shard");
        assert_eq!(certificate.epoch(), Epoch::new(2), "its epoch");
        assert_eq!(
            Registration::parse(&format!("{text}{}\n", signed("vouch", 1))),
            Err(RegistrationError::Vouched),
            "no vouches"
        );
    }

    #[test]
    fn a_registration_names_its_registry_shard_and_members() {
        let member = member(1, "alice");
        for (text, error) in [
            (format!("shard 40\n{member}"), RegistrationError::NoRegistry),
            (format!("registry 90\n{member}"), RegistrationError::NoShard),
            (
                "registry 90\nshard 40\n".to_owned(),
                RegistrationError::Committee(oleaph_bft::Unfit::Empty),
            ),
            (
                format!("registry 90\nshard 40\nepoch 1\nepoch 2\n{member}"),
                RegistrationError::Line {
                    line: 4,
                    problem: Problem::SecondEpoch,
                },
            ),
            (
                format!("registry 90\nregistry 91\nshard 40\n{member}"),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::SecondShard,
                },
            ),
            (
                format!("registry 90\nshard 40\nepoch x\n{member}"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::Unreadable,
                },
            ),
            (
                format!("registry 90\nshard 40\nprove\n{member}"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::Unknown(Form::Registration),
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
        let twice = format!(
            "registry 90\nshard 40\n{member}\n{}\n{}\n",
            signed("vouch", 1),
            signed("vouch", 1)
        );
        assert!(
            matches!(
                Registration::parse(&twice),
                Err(RegistrationError::Line {
                    line: 5,
                    problem: Problem::SameSigner(_),
                })
            ),
            "one vouch each"
        );
    }

    #[test]
    fn a_vouch_line_reads_back() {
        let line = signed("vouch", 1);
        let signature = line.rsplit(' ').next().unwrap().parse().unwrap();
        assert_eq!(vouch(oleaph_raft::NodeId::new(1), &signature), line);
    }
}
