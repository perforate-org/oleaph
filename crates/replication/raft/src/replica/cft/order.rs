//! What a shard's log holds for its machine, as `oleaph-cft` commands.
//!
//! ```text
//! order = 0 | moment u64 | command   a client's command
//!       | 4 | moment u64 | drawn [32] | command
//!                                    one that may draw random values, and
//!                                    what they are made of
//!       | 1 | moment u64 | members | split
//!                                    a split of the shard, and the
//!                                    members the new shard starts with
//!       | 2 | node u64 | peer        where a member is reached
//!       | 3 | moment u64             how far the leader may answer
//!       | 4 | course                 by which level the next ones are done
//! ```
//!
//! `members` are as [`Members::encode`] writes them.

use oleaph_cft::Members;
use oleaph_codec::{DecodeError, Reader};
use oleaph_levels::{Course, Level};
use oleaph_shard::Split;
use oleaph_storage::{Chance, Command, Deadline};

use crate::proposal::{Kind, Proposal};
use crate::types::{NodeId, Peer};

const COMMAND: u8 = 0;
const SPLIT: u8 = 1;
const MEET: u8 = 2;
const PLEDGE: u8 = 3;
const COURSE: u8 = 4;
const DRAWING: u8 = 5;

/// One command of a shard's log, as its leader puts it there: replicas read
/// it back as [`Logged`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Order {
    /// A client's command for the keys: a proposal of
    /// [`Proposal::new`].
    Command(Proposal),
    /// A split of the shard, a proposal of [`Proposal::split`], with the
    /// members the new shard starts with: those of the log the split is
    /// in, as its leader appended it. Its leader stamped it as it does a
    /// command: it answered nothing at or past that moment before.
    Split(Deadline, Proposal, Members),
    /// A member is reached at a peer. A leader orders it before the
    /// change that brings the member in, so every replica of the change
    /// can reach it.
    Meet(NodeId, Peer),
    /// Its leader may answer reads up to a moment past the shard's clock
    /// (see [`super::pledge`]).
    Pledge(Deadline),
    /// The registry decided on a course, and the shard takes it.
    Course(Course),
}

impl Order {
    /// Its encoding, as the log holds it.
    ///
    /// # Errors
    ///
    /// When the members are too many, or the proposal is not of the kind
    /// its order names.
    pub(crate) fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Command(proposal) => {
                out.reserve_exact(proposal.len().saturating_add(1));
                out.push(match proposal.kind() {
                    Kind::Command => COMMAND,
                    Kind::Drawing => DRAWING,
                    Kind::Split => return Err(mismatched()),
                });
                proposal.put(&mut out);
            }
            Self::Split(moment, proposal, members) => {
                if proposal.kind() != Kind::Split {
                    return Err(mismatched());
                }
                out.push(SPLIT);
                out.extend_from_slice(&moment.nanos().to_le_bytes());
                members.encode(&mut out)?;
                proposal.put(&mut out);
            }
            Self::Meet(id, peer) => {
                out.push(MEET);
                out.extend_from_slice(&id.get().to_le_bytes());
                peer.encode(&mut out);
            }
            Self::Pledge(moment) => {
                out.push(PLEDGE);
                out.extend_from_slice(&moment.nanos().to_le_bytes());
            }
            Self::Course(course) => {
                out.push(COURSE);
                course.encode(&mut out);
            }
        }
        Ok(out)
    }

    /// The moment the command `encoded` holds is stamped with, when it is
    /// one for the keys, without decoding it.
    pub(crate) fn moment(encoded: &[u8]) -> Option<Deadline> {
        let command = encoded.strip_prefix(&[COMMAND]);
        let command = command.or_else(|| encoded.strip_prefix(&[DRAWING]))?;
        Reader::new(command).read().ok().map(Deadline::from_nanos)
    }

    /// The member the command `encoded` names, and where it is reached, when
    /// it is one that does, without decoding any other.
    pub(crate) fn met(encoded: &[u8]) -> Option<(NodeId, Peer)> {
        let mut reader = Reader::new(encoded.strip_prefix(&[MEET])?);
        let id = NodeId::new(reader.read().ok()?);
        Some((id, Peer::decode(&mut reader).ok()?))
    }
}

/// An order as a replica reads it from its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Logged {
    /// A client's command for the keys, the moment its leader stamped it with,
    /// and what the random values that it draws are made of.
    Command(Deadline, Chance, Command),
    /// A split of the shard, the moment its leader stamped it with, and
    /// the members the new shard starts with.
    Split(Deadline, Split, Members),
    /// A member is reached at a peer.
    Meet(NodeId, Peer),
    /// The leader may answer reads up to a moment past the shard's clock.
    Pledge(Deadline),
    /// The registry decided on a course, and the shard takes it.
    Course(Course),
    /// A command of a form that the shard's level does not have: whoever
    /// proposed it did not know yet that the shard went back. It does
    /// nothing, on a release that knows the form too.
    Foreign,
}

impl Logged {
    /// Reads what [`Order::encode`] wrote, all of `bytes`, in a shard that does
    /// commands by `level`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold no order.
    pub(crate) fn decode(level: Level, bytes: &[u8]) -> Result<Self, DecodeError> {
        let (&tag, rest) = bytes.split_first().ok_or(DecodeError::Truncated)?;
        let mut reader = Reader::new(rest);
        let order = match tag {
            COMMAND => {
                let moment = Deadline::from_nanos(reader.read()?);
                return Self::command(level, (moment, Chance::Missing), reader.rest());
            }
            DRAWING => {
                let moment = Deadline::from_nanos(reader.read()?);
                let chance = Chance::Drawn(reader.read()?);
                return Self::command(level, (moment, chance), reader.rest());
            }
            SPLIT => {
                let moment = Deadline::from_nanos(reader.read()?);
                let members = Members::decode(&mut reader)?;
                Self::Split(moment, Split::decode(&mut reader)?, members)
            }
            MEET => {
                let id = NodeId::new(reader.read()?);
                Self::Meet(id, Peer::decode(&mut reader)?)
            }
            PLEDGE => Self::Pledge(Deadline::from_nanos(reader.read()?)),
            COURSE => Self::Course(Course::decode(&mut reader)?),
            _ => return Err(DecodeError::Invalid),
        };
        reader.finish()?;
        Ok(order)
    }

    /// The command of a client that `encoded` holds, with the moment of
    /// its leader and what it draws of.
    fn command(
        level: Level,
        (moment, chance): (Deadline, Chance),
        encoded: &[u8],
    ) -> Result<Self, DecodeError> {
        match Command::decode(level, encoded) {
            Ok(command) => Ok(Self::Command(moment, chance, command)),
            Err(DecodeError::Level(_)) => Ok(Self::Foreign),
            Err(error) => Err(error),
        }
    }
}

/// The error of an order whose proposal is of another kind.
fn mismatched() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "the proposal is not of the order's kind",
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_cft::Members;
    use oleaph_codec::DecodeError;
    use oleaph_levels::{Course, Level, Release, Step};
    use oleaph_shard::{Epoch, ShardId, Split};
    use oleaph_storage::{Chance, Command, Deadline, WriteBatch};

    use super::{Logged, Order};
    use crate::proposal::Proposal;
    use crate::replica::cft::machine::herald::testing::say;
    use crate::types::NodeId;
    use crate::types::testing::peer;

    fn put() -> Command {
        Command::Kv(WriteBatch::new().put("k", "v"))
    }

    fn command() -> Proposal {
        Proposal::new(put(), Deadline::from_millis(7)).unwrap()
    }

    fn at_m() -> Split {
        Split::new("m", ShardId::new(2), Epoch::ZERO)
    }

    fn split() -> Proposal {
        Proposal::split(at_m()).unwrap()
    }

    fn members() -> Members {
        let voters: BTreeSet<NodeId> = [1, 2, 3].map(NodeId::new).into();
        Members::new(voters, [NodeId::new(4)].into())
    }

    /// The order of a call of an app, with what its random values are made of.
    fn drawing() -> (Order, Logged) {
        let moment = Deadline::from_millis(8);
        let proposal = Proposal::new(say("draw"), moment).unwrap();
        let mut bytes = Vec::new();
        proposal.put(&mut bytes);
        let drawn = bytes[8..40].try_into().unwrap();
        let logged = Logged::Command(moment, Chance::Drawn(drawn), say("draw"));
        (Order::Command(proposal), logged)
    }

    fn raised() -> Course {
        Course::first(Release::OURS).then(Step::Raise).unwrap()
    }

    /// Each kind of order, and what a replica reads of it.
    fn orders() -> Vec<(Order, Logged)> {
        let (third, moment) = (NodeId::new(3), Deadline::from_nanos(1_234));
        vec![
            (
                Order::Command(command()),
                Logged::Command(Deadline::from_millis(7), Chance::Missing, put()),
            ),
            drawing(),
            (
                Order::Split(moment, split(), members()),
                Logged::Split(moment, at_m(), members()),
            ),
            (Order::Meet(third, peer(3)), Logged::Meet(third, peer(3))),
            (Order::Pledge(moment), Logged::Pledge(moment)),
            (Order::Course(raised()), Logged::Course(raised())),
        ]
    }

    #[test]
    fn every_order_reads_back_as_written() {
        for (order, logged) in orders() {
            let bytes = order.encode().unwrap();
            let met = if let Order::Meet(id, peer) = order {
                Some((id, peer))
            } else {
                None
            };
            assert_eq!(Order::met(&bytes), met, "{bytes:?}");
            assert_eq!(
                Logged::decode(Level::FIRST, &bytes),
                Ok(logged),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn no_two_calls_of_an_app_draw_from_the_same() {
        let [first, second] = [drawing().1, drawing().1];
        assert_ne!(first, second);
    }

    #[test]
    fn a_proposal_goes_only_in_an_order_of_its_kind() {
        let stamped = Order::Split(Deadline::ZERO, command(), members());
        for order in [Order::Command(split()), stamped] {
            let refused = order.encode().unwrap_err();
            assert_eq!(
                refused.kind(),
                std::io::ErrorKind::InvalidInput,
                "{order:?}"
            );
        }
    }

    #[test]
    fn an_order_with_bytes_missing_or_left_over_is_refused() {
        assert_eq!(
            Logged::decode(Level::FIRST, &[]),
            Err(DecodeError::Truncated),
            "nothing"
        );
        assert_eq!(
            Logged::decode(Level::FIRST, &[9]),
            Err(DecodeError::Invalid),
            "no such tag"
        );
        for (order, _) in orders() {
            let mut bytes = order.encode().unwrap();
            bytes.push(0);
            assert!(
                Logged::decode(Level::FIRST, &bytes).is_err(),
                "one byte too many"
            );
            bytes.truncate(bytes.len().saturating_sub(2));
            assert!(
                Logged::decode(Level::FIRST, &bytes).is_err(),
                "one byte short"
            );
        }
    }

    #[test]
    fn a_command_of_a_later_form_is_foreign_to_the_level() {
        let order = Order::Command(Proposal::new(Command::Tick, Deadline::ZERO).unwrap());
        let mut bytes = order.encode().unwrap();
        bytes[9] = bytes[9].checked_add(1).unwrap();
        assert_eq!(Logged::decode(Level::FIRST, &bytes), Ok(Logged::Foreign));
        assert_ne!(
            Logged::decode(Level::FIRST.next(), &bytes),
            Ok(Logged::Foreign),
            "the level after has it"
        );
    }
}
