//! The commands a block carries with it.
//!
//! A batch travels with its block when it is short, [`Batch::LIMIT`] bytes
//! at most: the block is then whole as soon as it comes, and its commands
//! are committed with it. Longer loads travel apart, named by their hash
//! ([`Payload::External`](super::Payload::External)).
//!
//! To the consensus a command is bytes: what they mean is the ledger's.

use std::collections::VecDeque;

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::{Placed, Sequence};

use super::payload::{Carried, Payload};

/// How many bytes the length before each command is.
const PREFIX: usize = 4;

/// A command too long to travel with a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a command of {0} bytes is too long to travel with a block")]
pub struct TooLong(usize);

/// A command as the consensus sees it: bytes, few enough to travel with
/// a block.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Command(Vec<u8>);

impl Command {
    /// How many bytes a command is at most: what a batch holds of one
    /// command alone.
    pub const LIMIT: usize = Batch::LIMIT.saturating_sub(PREFIX);

    /// The command of `bytes`.
    ///
    /// # Errors
    ///
    /// When a batch of this command alone were longer than
    /// [`Batch::LIMIT`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, TooLong> {
        let command = Self(bytes);
        if command.framed() > Batch::LIMIT {
            return Err(TooLong(command.0.len()));
        }
        Ok(command)
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// How many bytes it takes in a batch.
    const fn framed(&self) -> usize {
        self.0.len().saturating_add(PREFIX)
    }
}

/// The commands of one block, in the order to apply them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    commands: Vec<Command>,
}

impl Batch {
    /// How many bytes a batch is at most: 64 KiB.
    pub const LIMIT: usize = 64 * 1024;

    /// No commands.
    pub const EMPTY: Self = Self {
        commands: Vec::new(),
    };

    /// The batch of the first commands of `waiting` that fit, which it
    /// takes from there.
    #[must_use]
    pub fn fill(waiting: &mut VecDeque<Command>) -> Self {
        let mut room = Self::LIMIT;
        let mut count = 0_usize;
        for command in waiting.iter() {
            let Some(left) = room.checked_sub(command.framed()) else {
                break;
            };
            room = left;
            count = count.saturating_add(1);
        }
        Self {
            commands: waiting.drain(..count).collect(),
        }
    }

    /// The commands.
    #[must_use]
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// What a header says of this batch: its length and the hash that
    /// names its commands in their order, or that there is none.
    ///
    /// The hash is the root of the tree over the commands
    /// ([`Sequence`]), so that one of them is shown to be among a
    /// block's without the others ([`Batch::placed`]).
    #[must_use]
    pub fn payload(&self) -> Payload {
        if self.commands.is_empty() {
            return Payload::Empty;
        }
        // A batch is no longer than `LIMIT`, which a `u32` holds.
        let len = u32::try_from(self.encoded()).unwrap_or(u32::MAX);
        Payload::Inline(Carried::new(len, self.tree().root()))
    }

    /// What shows that the command at `at`, counted from 0, is one of
    /// this batch's, to one that holds the header's word of the batch
    /// ([`Payload::holds`]): `None` when it has no such command.
    #[must_use]
    pub fn placed(&self, at: u32) -> Option<Placed> {
        self.tree().placed(at)
    }

    /// The tree over the commands.
    fn tree(&self) -> Sequence {
        Sequence::of(self.commands.iter().map(Command::as_bytes))
    }

    /// How many bytes [`Batch::encode`] writes.
    fn encoded(&self) -> usize {
        self.commands
            .iter()
            .fold(0, |sum, command| sum.saturating_add(command.framed()))
    }

    /// The commands one after another, the length of each, `u32`, before
    /// it.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for command in &self.commands {
            // A command is no longer than `LIMIT`.
            let len = u32::try_from(command.0.len()).unwrap_or(u32::MAX);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&command.0);
        }
        out
    }

    /// Reads a batch written by [`Batch::encode`], all of `bytes`.
    ///
    /// # Errors
    ///
    /// When the bytes are more than [`Batch::LIMIT`], or end within a
    /// command.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() > Self::LIMIT {
            return Err(DecodeError::Invalid);
        }
        let mut commands = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = framed(rest).ok_or(DecodeError::Truncated)?;
            let (command, after) = rest
                .get(PREFIX..)
                .and_then(|unread| unread.split_at_checked(len))
                .ok_or(DecodeError::Truncated)?;
            commands.push(Command(command.to_vec()));
            rest = after;
        }
        Ok(Self { commands })
    }
}

/// How long the first command of `bytes` is, after the length before it:
/// none when the bytes end within the length or the command.
fn framed(bytes: &[u8]) -> Option<usize> {
    let (prefix, rest) = bytes.split_first_chunk::<PREFIX>()?;
    let len = usize::try_from(u32::from_le_bytes(*prefix)).ok()?;
    (len <= rest.len()).then_some(len)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use proptest::prelude::*;

    use super::{Batch, Command, PREFIX, TooLong};
    use crate::vertex::Payload;

    fn command(len: usize, fill: u8) -> Command {
        Command::new(vec![fill; len]).unwrap()
    }

    #[test]
    fn a_command_is_as_long_as_a_batch_holds_at_most() {
        assert_eq!(Batch::LIMIT, 65_536, "64 KiB");
        let most = Batch::LIMIT - PREFIX;
        assert_eq!(command(most, 1).as_bytes().len(), most);
        assert_eq!(Command::new(vec![1; most + 1]), Err(TooLong(most + 1)));
    }

    #[test]
    fn a_batch_takes_the_first_commands_that_fit_and_leaves_the_rest() {
        let half = (Batch::LIMIT >> 1) - PREFIX;
        let mut waiting: VecDeque<Command> = [
            command(half, 1),
            command(half, 2),
            command(1, 3),
            command(0, 4),
        ]
        .into();
        let first = Batch::fill(&mut waiting);
        assert_eq!(first.commands(), [command(half, 1), command(half, 2)]);
        assert_eq!(first.encode().len(), Batch::LIMIT, "full to the last byte");
        let second = Batch::fill(&mut waiting);
        assert_eq!(second.commands(), [command(1, 3), command(0, 4)]);
        assert!(waiting.is_empty());
        assert_eq!(Batch::fill(&mut waiting), Batch::EMPTY);
    }

    #[test]
    fn a_header_tells_batches_apart() {
        let mut one: VecDeque<Command> = [command(3, 1)].into();
        let mut other: VecDeque<Command> = [command(3, 2)].into();
        let (one, other) = (Batch::fill(&mut one), Batch::fill(&mut other));
        let Payload::Inline(carried) = one.payload() else {
            panic!("a batch with a command is carried");
        };
        assert_eq!(carried.size(), 7);
        assert_ne!(one.payload(), other.payload());
        assert_eq!(
            one.payload(),
            Batch::decode(&one.encode()).unwrap().payload()
        );
        assert_eq!(Batch::EMPTY.payload(), Payload::Empty);
        // An empty command is a command.
        let mut empty: VecDeque<Command> = [command(0, 0)].into();
        assert_ne!(Batch::fill(&mut empty).payload(), Payload::Empty);
    }

    #[test]
    fn a_header_s_word_of_a_batch_shows_each_of_its_commands_alone() {
        let batch = Batch {
            commands: vec![command(3, 1), command(0, 2), command(9, 3)],
        };
        let said = batch.payload();
        let Payload::Inline(carried) = said else {
            panic!("{said:?}");
        };
        assert_eq!(usize::try_from(carried.size()), Ok(batch.encode().len()));
        for (at, held) in (0_u32..).zip(batch.commands()) {
            let placed = batch.placed(at).unwrap();
            assert!(said.holds(&placed, held.as_bytes()), "{at}");
            assert!(!said.holds(&placed, b"another"), "{at}");
            // Commands that travel apart are named by all their bytes.
            assert!(!Payload::External(carried).holds(&placed, held.as_bytes()));
            assert!(!Payload::Empty.holds(&placed, held.as_bytes()));
        }
        assert_eq!(batch.placed(3), None, "no fourth command");
        let first = batch.placed(0).unwrap();
        assert!(!said.holds(&first, command(0, 2).as_bytes()), "the second");
        let other = Batch {
            commands: vec![command(3, 1)],
        };
        assert!(!other.payload().holds(&first, command(3, 1).as_bytes()));
    }

    #[test]
    fn bytes_that_are_no_batch_are_refused() {
        assert_eq!(Batch::decode(&[]).unwrap(), Batch::EMPTY);
        assert!(Batch::decode(&[1, 0, 0]).is_err(), "half a length");
        assert!(Batch::decode(&[2, 0, 0, 0, 9]).is_err(), "half a command");
        let two = Batch::decode(&[1, 0, 0, 0, 7, 2, 0, 0, 0, 8, 9]).unwrap();
        assert_eq!(two.commands(), [command(1, 7), Command(vec![8, 9])]);
        assert!(Batch::decode(&vec![0; Batch::LIMIT]).is_ok());
        assert!(Batch::decode(&vec![0; Batch::LIMIT + PREFIX]).is_err());
    }

    proptest! {
        #[test]
        fn a_batch_reads_as_written(
            commands in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..40), 0..8),
        ) {
            let mut waiting: VecDeque<Command> = commands
                .into_iter()
                .map(|bytes| Command::new(bytes).unwrap())
                .collect();
            let batch = Batch::fill(&mut waiting);
            prop_assert!(waiting.is_empty());
            prop_assert_eq!(Batch::decode(&batch.encode()).unwrap(), batch);
        }

        #[test]
        fn decoding_any_bytes_is_total_and_exact(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(batch) = Batch::decode(&bytes) {
                prop_assert_eq!(batch.encode(), bytes);
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{PREFIX, framed};

    /// Finding the first command never panics, whatever the bytes and
    /// however many, and the command it finds lies within them, as long
    /// as the length before it says.
    #[kani::proof]
    fn the_first_command_lies_within_the_bytes() {
        let buf: [u8; PREFIX + 3] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        if let Some(found) = framed(&buf[..len]) {
            assert!(PREFIX + found <= len, "within the bytes");
            let said = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            assert!(u32::try_from(found) == Ok(said), "as long as it says");
        }
    }
}
