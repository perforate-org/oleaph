//! Proposals: what a client asks a shard's log to hold.

use std::fmt;

use oleaph_shard::Split;
use oleaph_storage::{Chance, Command, Deadline, Encoded, Reach};

use crate::error::{Error, Result};

/// The application data of an entry: a command for the shard's keys, or a
/// split of the shard.
///
/// Only [`Proposal::new`] and [`Proposal::split`] make one, so a proposal is
/// never longer than [`oleaph_wal::MAX_PAYLOAD_LEN`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    body: Body,
    /// What the random values that it draws are made of.
    chance: Chance,
}

/// What a proposal carries.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    /// A command, with its encoding, and the moment the leader that took
    /// it stamped it with: what deadlines are judged by as it applies.
    Command(Deadline, Encoded),
    /// A split, with its encoding.
    Split(Split, Vec<u8>),
}

/// What kind of order of the log a proposal is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A command that draws no random value.
    Command,
    /// A command with what the random values that it may draw are made of.
    Drawing,
    /// A split of the shard.
    Split,
}

impl Proposal {
    /// Encodes `command` for the log, stamped with `now`, the moment on
    /// the proposing node's wall clock ([`Clock`](crate::Clock)). Only a
    /// leader's proposals reach the log, so the moment is the leader's;
    /// replicas apply it at that moment, or at the last one they applied
    /// at if that is later.
    ///
    /// One that runs a program that may draw random values carries what they
    /// are made of, drawn here from the system: so every replica finds the
    /// same, and nobody knew it before the leader took the command.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] when the command is empty or too large to encode,
    /// [`Error::ProposalTooLarge`] when it is too long, and [`Error::Io`] when
    /// the system has no random bytes.
    pub fn new(command: Command, now: Deadline) -> Result<Self> {
        let chance = if command.may_draw() {
            Chance::fresh()?
        } else {
            Chance::Missing
        };
        Self::fitting(Body::Command(now, command.encode()?), chance)
    }

    /// A command that changes nothing ([`Command::nothing`]), stamped
    /// with `now`: what a write on the fast path that only names the
    /// writes its gateway gave up on carries.
    ///
    /// # Errors
    ///
    /// As [`Proposal::new`].
    pub fn nothing(now: Deadline) -> Result<Self> {
        Self::fitting(Body::Command(now, Command::nothing()?), Chance::Missing)
    }

    /// The same, stamped with `moment` instead, if it is a command.
    #[must_use]
    pub(crate) fn at(self, moment: Deadline) -> Self {
        let body = match self.body {
            Body::Command(_, encoded) => Body::Command(moment, encoded),
            split @ Body::Split(..) => split,
        };
        Self { body, ..self }
    }

    /// Encodes `split` for the log.
    ///
    /// # Errors
    ///
    /// [`Error::ProposalTooLarge`] when the split key is too long.
    pub fn split(split: Split) -> Result<Self> {
        let mut encoded = Vec::new();
        split.encode(&mut encoded)?;
        Self::fitting(Body::Split(split, encoded), Chance::Missing)
    }

    fn fitting(body: Body, chance: Chance) -> Result<Self> {
        let proposal = Self { body, chance };
        let len = proposal.len();
        if len > oleaph_wal::MAX_PAYLOAD_LEN {
            return Err(Error::ProposalTooLarge { len });
        }
        Ok(proposal)
    }

    /// What kind of order it is for.
    pub(crate) const fn kind(&self) -> Kind {
        match (&self.body, self.drawn()) {
            (Body::Split(..), _) => Kind::Split,
            (Body::Command(..), []) => Kind::Command,
            (Body::Command(..), _) => Kind::Drawing,
        }
    }

    /// What its command adds to the load of a shard, if it is one: how many
    /// bytes it takes, and the keys it reaches.
    pub(crate) fn load(&self) -> Option<(usize, Option<Reach<'_>>)> {
        match &self.body {
            Body::Command(_, encoded) => Some((encoded.payload().len(), encoded.command().reach())),
            Body::Split(..) => None,
        }
    }

    /// Whether others wait for it: it ends a transaction across shards, whose
    /// keys are locked until then, or goes before something else.
    pub(crate) const fn releases(&self) -> bool {
        match &self.body {
            Body::Command(_, encoded) => matches!(
                encoded.command(),
                Command::Decide(_) | Command::Collect(_) | Command::Tick
            ),
            Body::Split(..) => true,
        }
    }

    /// The random bytes that it carries for what it draws: none, if it draws
    /// nothing.
    const fn drawn(&self) -> &[u8] {
        match &self.chance {
            Chance::Drawn(drawn) => drawn,
            Chance::Call | Chance::Missing | _ => &[],
        }
    }

    /// Appends the bytes that go into the log: `moment u64 | command` for a
    /// command, with what it draws from, 32 bytes, between them if it may
    /// draw, and the split for a split.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        match &self.body {
            Body::Command(moment, encoded) => {
                out.extend_from_slice(&moment.nanos().to_le_bytes());
                out.extend_from_slice(self.drawn());
                out.extend_from_slice(encoded.payload());
            }
            Body::Split(_, encoded) => out.extend_from_slice(encoded),
        }
    }

    /// How many bytes [`Proposal::put`] appends.
    pub(crate) fn len(&self) -> usize {
        match &self.body {
            Body::Command(_, encoded) => {
                let stamped = encoded.payload().len().saturating_add(8);
                stamped.saturating_add(self.drawn().len())
            }
            Body::Split(_, encoded) => encoded.len(),
        }
    }
}

impl fmt::Display for Proposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.len();
        match &self.body {
            Body::Command(..) => write!(f, "proposal of {len} bytes"),
            Body::Split(split, _) => write!(f, "split of {} into {}", split.epoch(), split.right()),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Epoch, ShardId, Split};
    use oleaph_storage::{Command, WriteBatch};

    use super::Proposal;
    use crate::error::Error;

    #[test]
    fn a_proposal_shows_what_it_carries() {
        let proposal = Proposal::new(
            Command::Kv(WriteBatch::new().put("k", "v")),
            oleaph_storage::Deadline::ZERO,
        )
        .unwrap();
        let len = proposal.len();
        assert_eq!(
            proposal.to_string(),
            format!("proposal of {len} bytes"),
            "command"
        );
        let split = Proposal::split(Split::new("m", ShardId::new(2), Epoch::ZERO)).unwrap();
        assert_eq!(split.to_string(), "split of e0 into s2", "split");
    }

    #[test]
    fn a_split_key_that_leaves_no_room_for_its_header_is_too_long() {
        let at = vec![0; oleaph_wal::MAX_PAYLOAD_LEN];
        assert!(
            matches!(
                Proposal::split(Split::new(at, ShardId::new(2), Epoch::ZERO)),
                Err(Error::ProposalTooLarge { .. })
            ),
            "too large"
        );
        let told = oleaph_consensus::Error::from(Error::ProposalTooLarge { len: 1 });
        assert!(
            matches!(
                told,
                oleaph_consensus::Error::Storage(oleaph_storage::Error::BatchTooLarge)
            ),
            "as a command that is too long itself"
        );
    }

    #[test]
    fn a_proposal_is_as_long_as_a_record_of_the_log_at_most() {
        let split =
            |len: usize| Proposal::split(Split::new(vec![0; len], ShardId::new(2), Epoch::ZERO));
        let probe = 1 << 20;
        let header = split(probe).unwrap().len() - probe;
        let fills = oleaph_wal::MAX_PAYLOAD_LEN - header;
        assert!(split(fills).is_ok(), "as long as one");
        assert!(
            matches!(split(fills + 1), Err(Error::ProposalTooLarge { .. })),
            "one byte over"
        );
    }
}
