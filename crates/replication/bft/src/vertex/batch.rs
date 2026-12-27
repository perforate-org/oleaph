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
use oleaph_crypto::merkle::Digest;

use crate::order::Docket;

use super::packed::{pack, unpack};
use super::payload::{Carried, Payload};

/// Derives the hash of a batch from its bytes.
const BATCH_CONTEXT: &str = "oleaph 2026-12 bft dag batch";

/// How many bytes the length before each command is.
const PREFIX: usize = 4;

/// A command too long to travel with a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a command of {0} bytes is too long to travel with a block")]
pub struct TooLong(usize);

/// A command as the consensus sees it: bytes, few enough to travel with
/// a block.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Command(Docket);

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
        Self::of(Docket::new(bytes))
    }

    /// The command of `docket`.
    ///
    /// # Errors
    ///
    /// As for [`Command::new`].
    pub(crate) fn of(docket: Docket) -> Result<Self, TooLong> {
        let command = Self(docket);
        if command.framed() > Batch::LIMIT {
            return Err(TooLong(command.as_bytes().len()));
        }
        Ok(command)
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Its bytes, with what was read of them.
    pub(crate) const fn docket(&self) -> &Docket {
        &self.0
    }

    /// How many bytes it takes in a batch.
    pub(super) fn framed(&self) -> usize {
        self.as_bytes().len().saturating_add(PREFIX)
    }
}

/// The commands of one block, in the order to apply them, with the bytes
/// its author packed them in: none for no commands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    commands: Vec<Command>,
    packed: Vec<u8>,
}

impl Batch {
    /// How many bytes a batch is at most before it is packed: 256 KiB. A batch of 64 KiB
    /// held a member's share of a round's writes only while its peers
    /// were near: with 25 ms between them, 3,200 clients filled blocks
    /// of 64 KiB and waited rounds for room (4,700 writes a second), while
    /// blocks of 256 KiB carried 7,200 a second, and of 1 MiB no more.
    pub const LIMIT: usize = 256 * 1024;

    /// No commands.
    pub const EMPTY: Self = Self {
        commands: Vec::new(),
        packed: Vec::new(),
    };

    /// The batch of the first commands of `waiting` that fit, which it
    /// takes from there.
    #[must_use]
    pub fn fill(waiting: &mut VecDeque<Command>) -> Self {
        Self::gather(|room| fitting(waiting, room))
    }

    /// The batch of the commands `next` gives, one after another until it
    /// gives none: each time one that takes no more than the bytes left,
    /// which it is told.
    pub(super) fn gather(mut next: impl FnMut(usize) -> Option<Command>) -> Self {
        let mut room = Self::LIMIT;
        let mut commands = Vec::new();
        while let Some(command) = next(room) {
            room = room.saturating_sub(command.framed());
            commands.push(command);
        }
        if commands.is_empty() {
            return Self::EMPTY;
        }
        let packed = pack(&plain(&commands));
        Self { commands, packed }
    }

    /// The commands.
    #[must_use]
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// What a header says of this batch: its length before it is packed and
    /// the hash of its packed bytes, or that there is none.
    #[must_use]
    pub fn payload(&self) -> Payload {
        if self.commands.is_empty() {
            return Payload::Empty;
        }
        let digest = Digest::new(blake3::derive_key(BATCH_CONTEXT, &self.packed));
        let len = self.commands.iter().map(Command::framed);
        // A batch is no longer than `LIMIT`, which a `u32` holds.
        let len = u32::try_from(len.sum::<usize>()).unwrap_or(u32::MAX);
        Payload::Inline(Carried::new(len, digest))
    }

    /// Its bytes as its author packed them: the commands one after
    /// another, the length of each, `u32`, before it.
    #[must_use]
    pub fn packed(&self) -> &[u8] {
        &self.packed
    }

    /// The batch of the bytes `packed`, all of them.
    ///
    /// # Errors
    ///
    /// When they hold more than [`Batch::LIMIT`], or no command, or end
    /// within one.
    pub fn unpack(packed: &[u8]) -> Result<Self, DecodeError> {
        if packed.is_empty() {
            return Ok(Self::EMPTY);
        }
        let bytes = unpack(packed, Self::LIMIT)?;
        if bytes.is_empty() {
            return Err(DecodeError::Truncated);
        }
        let mut commands = Vec::new();
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let len = framed(rest).ok_or(DecodeError::Truncated)?;
            let (command, after) = rest
                .get(PREFIX..)
                .and_then(|unread| unread.split_at_checked(len))
                .ok_or(DecodeError::Truncated)?;
            commands.push(Command(command.into()));
            rest = after;
        }
        Ok(Self {
            commands,
            packed: packed.to_vec(),
        })
    }
}

/// `commands` one after another, the length of each, `u32`, before it.
fn plain(commands: &[Command]) -> Vec<u8> {
    let mut out = Vec::new();
    for command in commands {
        // A command is no longer than `LIMIT`.
        let len = u32::try_from(command.as_bytes().len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(command.as_bytes());
    }
    out
}

/// The first command of `waiting`, which it takes from there, if a batch
/// with `room` bytes left has room for it.
pub(super) fn fitting(waiting: &mut VecDeque<Command>, room: usize) -> Option<Command> {
    let _fits = waiting.front().filter(|command| command.framed() <= room)?;
    waiting.pop_front()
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

    use super::{Batch, Command, PREFIX, TooLong, pack, plain};
    use crate::vertex::Payload;

    fn command(len: usize, fill: u8) -> Command {
        Command::new(vec![fill; len]).unwrap()
    }

    #[test]
    fn a_command_is_as_long_as_a_batch_holds_at_most() {
        assert_eq!(Batch::LIMIT, 262_144, "256 KiB");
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
        let bytes = plain(first.commands()).len();
        assert_eq!(bytes, Batch::LIMIT, "full to the last byte");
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
            Batch::unpack(one.packed()).unwrap().payload()
        );
        assert_eq!(Batch::EMPTY.payload(), Payload::Empty);
        // An empty command is a command.
        let mut empty: VecDeque<Command> = [command(0, 0)].into();
        assert_ne!(Batch::fill(&mut empty).payload(), Payload::Empty);
    }

    #[test]
    fn bytes_that_are_no_batch_are_refused() {
        let read = |bytes: &[u8]| Batch::unpack(&pack(bytes));
        assert_eq!(Batch::unpack(&[]).unwrap(), Batch::EMPTY);
        assert!(read(&[]).is_err(), "no commands take no bytes");
        assert!(read(&[1, 0, 0]).is_err(), "half a length");
        assert!(read(&[2, 0, 0, 0, 9]).is_err(), "half a command");
        let two = read(&[1, 0, 0, 0, 7, 2, 0, 0, 0, 8, 9]).unwrap();
        assert_eq!(
            two.commands(),
            [command(1, 7), Command::new(vec![8, 9]).unwrap()]
        );
        assert!(read(&vec![0; Batch::LIMIT]).is_ok());
        assert!(read(&vec![0; Batch::LIMIT + PREFIX]).is_err());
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
            prop_assert_eq!(Batch::unpack(batch.packed()).unwrap(), batch);
        }

        #[test]
        fn decoding_any_bytes_is_total_and_exact(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(batch) = Batch::unpack(&bytes) {
                prop_assert_eq!(batch.packed(), &bytes);
            }
            // What is packed well may be no commands all the same.
            if let Ok(batch) = Batch::unpack(&pack(&bytes)) {
                prop_assert_eq!(plain(batch.commands()), bytes);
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
