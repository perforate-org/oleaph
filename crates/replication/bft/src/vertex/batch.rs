//! The commands a block carries with it.
//!
//! A batch is made of sections, [`Batch::LIMIT`] bytes at most in all, and
//! its block is whole only with every one of them: its commands are
//! committed with it. Their author sends each [`Section`] as soon as the
//! commands that wait fill one, before the block that is to carry it, so
//! that the others have read and checked most of a batch by the time its
//! block comes. A single command longer than a section travels apart, named
//! by its hash ([`Payload::External`](super::Payload::External)).
//!
//! That the commands go ahead of the block is the way of Narwhal (Danezis
//! et al., 2022) and of Raptr (2025), but a block here promises no more than
//! before: no member takes it in until it holds all of it.
//!
//! To the consensus a command is bytes: what they mean is the ledger's.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Digest;
use oleaph_packed::{pack, unpack};

use crate::order::Docket;
use crate::wire::{put_count, read_count};

use super::payload::{Carried, Payload};

/// Derives the hash of a batch from those of its sections.
const BATCH_CONTEXT: &str = "oleaph 2026-12 bft dag batch";

/// Derives the hash of a section from its bytes.
const SECTION_CONTEXT: &str = "oleaph 2026-12 bft dag section";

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
    /// How many bytes a command is at most: what a section holds of one
    /// command alone.
    pub const LIMIT: usize = Section::LIMIT.saturating_sub(PREFIX);

    /// The command of `bytes`.
    ///
    /// # Errors
    ///
    /// When a section of this command alone were longer than
    /// [`Section::LIMIT`].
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
        if command.framed() > Section::LIMIT {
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
    pub(crate) fn framed(&self) -> usize {
        self.as_bytes().len().saturating_add(PREFIX)
    }
}

/// Some of the commands of a block, in the order to apply them, with the
/// bytes its author packed them in: one at least.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section(Arc<Packed>);

/// What a [`Section`] holds.
#[derive(Debug, PartialEq, Eq)]
struct Packed {
    commands: Vec<Command>,
    /// How many bytes they are before they are packed.
    len: usize,
    bytes: Vec<u8>,
    name: Digest,
}

impl Section {
    /// How many bytes a section is at most before it is packed: 256 KiB.
    pub const LIMIT: usize = 262_144;

    /// How many bytes its author fills a section to, if there are as many:
    /// 64 KiB, as far back as LZ4 looks. Shorter ones would go sooner, and
    /// cost more messages.
    pub(super) const FULL: usize = 65_536;

    /// The section of the commands `next` gives, one after another until it
    /// is full or `next` gives none: each time one that takes no more than
    /// the bytes left of `most`, or of [`Section::LIMIT`], which it is told.
    pub(super) fn gather(
        most: usize,
        mut next: impl FnMut(usize) -> Option<Command>,
    ) -> Option<Self> {
        let most = most.min(Self::LIMIT);
        let mut len = 0_usize;
        let mut commands = Vec::new();
        while len < Self::FULL
            && let Some(command) = next(most.saturating_sub(len))
        {
            len = len.saturating_add(command.framed());
            commands.push(command);
        }
        let bytes = pack(&plain(&commands));
        (!commands.is_empty()).then(|| Self::of(commands, len, bytes))
    }

    /// The section of `commands`, `len` bytes packed in `bytes`.
    fn of(commands: Vec<Command>, len: usize, bytes: Vec<u8>) -> Self {
        let name = Digest::new(blake3::derive_key(SECTION_CONTEXT, &bytes));
        Self(Arc::new(Packed {
            commands,
            len,
            bytes,
            name,
        }))
    }

    /// The commands.
    #[must_use]
    pub fn commands(&self) -> &[Command] {
        &self.0.commands
    }

    /// The hash of its packed bytes.
    #[must_use]
    pub fn name(&self) -> Digest {
        self.0.name
    }

    /// How many bytes its commands are before they are packed.
    pub(crate) fn size(&self) -> usize {
        self.0.len
    }

    /// Its bytes as its author packed them: the commands one after
    /// another, the length of each, `u32`, before it.
    #[must_use]
    pub fn packed(&self) -> &[u8] {
        &self.0.bytes
    }

    /// The section of the bytes `packed`, all of them.
    ///
    /// # Errors
    ///
    /// When they hold more than [`Section::LIMIT`], or no command, or end
    /// within one.
    pub fn unpack(packed: &[u8]) -> Result<Self, DecodeError> {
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
        Ok(Self::of(commands, bytes.len(), packed.to_vec()))
    }
}

/// The commands of one block, in the order to apply them, as the sections
/// its author packed them in: none for no commands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    sections: Vec<Section>,
}

impl Batch {
    /// How many bytes a batch is at most before it is packed: 4 MiB, a
    /// quarter of what may wait of a member's ([`Quota`](crate::dag::Quota)).
    ///
    /// A member makes a block a round, and the further apart the members are,
    /// the longer a round takes: a block has to carry all that came in the
    /// meantime, or the delay decides how much the shard writes. With 80 ms
    /// between the members, blocks of 1 MiB carried 750 writes of 40 KB a
    /// second, however many clients there were, and a third of the machine was
    /// idle. As the sections go ahead of their block, a longer one comes no
    /// later.
    pub const LIMIT: usize = 4_194_304;

    /// More sections than an author makes of one batch: two next to each
    /// other come to more than [`Section::FULL`], as a section is shorter
    /// only when the command after it is long.
    pub(super) const SECTIONS: usize = 136;

    /// No commands.
    pub const EMPTY: Self = Self {
        sections: Vec::new(),
    };

    /// The batch of the first commands of `waiting` that fit, which it
    /// takes from there.
    #[must_use]
    pub fn fill(waiting: &mut VecDeque<Command>) -> Self {
        let mut batch = Self::EMPTY;
        while let Some(section) = Section::gather(batch.room(), |room| fitting(waiting, room)) {
            batch.sections.push(section);
        }
        batch
    }

    /// The batch of `sections`: none, if they come to more than
    /// [`Batch::LIMIT`].
    pub(super) fn of(sections: Vec<Section>) -> Option<Self> {
        let batch = Self { sections };
        (batch.size() <= Self::LIMIT).then_some(batch)
    }

    /// Adds `section`, which has room, after the others.
    pub(super) fn push(&mut self, section: Section) {
        self.sections.push(section);
    }

    /// Its sections.
    #[must_use]
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The commands.
    pub fn commands(&self) -> impl DoubleEndedIterator<Item = &Command> {
        self.sections.iter().flat_map(Section::commands)
    }

    /// How many bytes its commands are before they are packed.
    pub(super) fn size(&self) -> usize {
        self.sections.iter().map(Section::size).sum()
    }

    /// How many bytes of commands it has room for.
    pub(super) fn room(&self) -> usize {
        self.room_within(Self::LIMIT)
    }

    /// How many bytes of commands it has room for, if it is to have `most` at
    /// most.
    pub(super) fn room_within(&self, most: usize) -> usize {
        most.min(Self::LIMIT).saturating_sub(self.size())
    }

    /// What a header says of this batch: its length before it is packed and
    /// the hash of its sections' names, or that there is none.
    #[must_use]
    pub fn payload(&self) -> Payload {
        if self.sections.is_empty() {
            return Payload::Empty;
        }
        let mut hasher = blake3::Hasher::new_derive_key(BATCH_CONTEXT);
        for section in &self.sections {
            let _named = hasher.update(section.name().as_bytes());
        }
        let digest = Digest::new(*hasher.finalize().as_bytes());
        // A batch is no longer than `LIMIT`, which a `u32` holds.
        let len = u32::try_from(self.size()).unwrap_or(u32::MAX);
        Payload::Inline(Carried::new(len, digest))
    }

    /// Writes the count of its sections, `u32`, then each as its author
    /// packed it ([`Section::packed`]), its length, `u32`, before it.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.sections.len())?;
        self.sections
            .iter()
            .try_for_each(|section| put_bytes(out, section.packed()))
    }

    /// Reads a batch written by [`Batch::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early, a section is none, or they come to more
    /// than [`Batch::LIMIT`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut batch = Self::EMPTY;
        for _ in 0..read_count(reader)? {
            let section = Section::unpack(reader.bytes()?)?;
            if section.size() > batch.room() {
                return Err(DecodeError::Invalid);
            }
            batch.push(section);
        }
        Ok(batch)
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

/// The first command of `waiting`, which it takes from there, if a section
/// with `room` bytes left has room for it.
fn fitting(waiting: &mut VecDeque<Command>, room: usize) -> Option<Command> {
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

    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{Batch, Command, PREFIX, Section, TooLong, fitting, pack, plain};
    use crate::vertex::Payload;

    impl Batch {
        /// The batch of `sections`, however long.
        pub(crate) const fn over(sections: Vec<Section>) -> Self {
            Self { sections }
        }
    }

    fn command(len: usize, fill: u8) -> Command {
        Command::new(vec![fill; len]).unwrap()
    }

    fn written(batch: &Batch) -> Vec<u8> {
        let mut bytes = Vec::new();
        batch.encode(&mut bytes).unwrap();
        bytes
    }

    fn read(bytes: &[u8]) -> Result<Batch, DecodeError> {
        let mut reader = Reader::new(bytes);
        let batch = Batch::decode(&mut reader)?;
        reader.finish()?;
        Ok(batch)
    }

    #[test]
    fn a_command_is_as_long_as_a_section_holds_at_most() {
        assert_eq!(Section::LIMIT, 262_144, "256 KiB");
        let most = Section::LIMIT - PREFIX;
        assert_eq!(command(most, 1).as_bytes().len(), most);
        assert_eq!(Command::new(vec![1; most + 1]), Err(TooLong(most + 1)));
    }

    #[test]
    fn a_batch_takes_the_first_commands_that_fit_and_leaves_the_rest() {
        assert_eq!(Batch::LIMIT, 4_194_304, "4 MiB");
        let half = (Batch::LIMIT >> 5) - PREFIX;
        let given: Vec<Command> = (0..32).map(|tag| command(half, tag)).collect();
        let mut waiting: VecDeque<Command> = given.clone().into();
        waiting.extend([command(1, 8), command(0, 9)]);
        let first = Batch::fill(&mut waiting);
        assert!(first.commands().eq(&given));
        assert_eq!(first.room(), 0, "full to the last byte");
        let Payload::Inline(carried) = first.payload() else {
            panic!("a full batch is carried");
        };
        assert_eq!(usize::try_from(carried.size()), Ok(Batch::LIMIT));
        let second = Batch::fill(&mut waiting);
        assert!(second.commands().eq(&[command(1, 8), command(0, 9)]));
        assert_eq!(second.room(), Batch::LIMIT - 9);
        assert!(waiting.is_empty());
        assert_eq!(Batch::fill(&mut waiting), Batch::EMPTY);
    }

    #[test]
    fn a_section_ends_once_it_is_full_and_not_before() {
        let sizes = |lens: &[usize]| {
            let commands = lens.iter().map(|len| command(len - PREFIX, 1));
            let batch = Batch::fill(&mut commands.collect());
            batch
                .sections()
                .iter()
                .map(Section::size)
                .collect::<Vec<_>>()
        };
        let full = Section::FULL;
        assert_eq!(sizes(&[full, 9]), [full, 9]);
        assert_eq!(sizes(&[full - 1, 9, 9]), [full + 8, 9]);
        // One that a section has no room left for starts the next.
        let most = Section::LIMIT;
        assert_eq!(sizes(&[9, most - 9, 9]), [most, 9]);
        assert_eq!(sizes(&[9, most - 8, 9]), [9, most - 8, 9]);
        // A section takes no more than there is room for in the batch.
        let mut waiting: VecDeque<Command> = [command(5, 1), command(5, 2)].into();
        let section = Section::gather(17, |room| fitting(&mut waiting, room)).unwrap();
        assert_eq!(section.commands(), [command(5, 1)]);
        assert_eq!(waiting.len(), 1);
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
        assert_eq!(one.payload(), read(&written(&one)).unwrap().payload());
        assert_eq!(Batch::EMPTY.payload(), Payload::Empty);
        // An empty command is a command.
        let mut empty: VecDeque<Command> = [command(0, 0)].into();
        assert_ne!(Batch::fill(&mut empty).payload(), Payload::Empty);
        // And so are the order of the sections, and how many there are.
        let both = |sections: [&Batch; 2]| {
            let sections = sections.iter().flat_map(|batch| batch.sections().to_vec());
            Batch::of(sections.collect()).unwrap().payload()
        };
        assert_ne!(both([&one, &other]), both([&other, &one]));
        assert_ne!(both([&one, &Batch::EMPTY]), both([&one, &one]));
    }

    #[test]
    fn bytes_that_are_no_section_are_refused() {
        let read = |bytes: &[u8]| Section::unpack(&pack(bytes));
        assert!(Section::unpack(&[]).is_err());
        assert!(read(&[]).is_err(), "no commands take no bytes");
        assert!(read(&[1, 0, 0]).is_err(), "half a length");
        assert!(read(&[2, 0, 0, 0, 9]).is_err(), "half a command");
        let two = read(&[1, 0, 0, 0, 7, 2, 0, 0, 0, 8, 9]).unwrap();
        assert_eq!(
            two.commands(),
            [command(1, 7), Command::new(vec![8, 9]).unwrap()]
        );
        assert!(read(&vec![0; Section::LIMIT]).is_ok());
        assert!(read(&vec![0; Section::LIMIT + PREFIX]).is_err());
    }

    #[test]
    fn a_batch_of_more_than_it_holds_is_none() {
        let long = |len: usize| Section::unpack(&pack(&plain(&[command(len, 1)]))).unwrap();
        let mut sections = vec![long(Command::LIMIT); 16];
        let full = Batch::of(sections.clone()).unwrap();
        assert_eq!(read(&written(&full)), Ok(full));
        sections.push(long(0));
        assert_eq!(Batch::of(sections.clone()), None);
        assert_eq!(
            read(&written(&Batch::over(sections))),
            Err(DecodeError::Invalid)
        );
    }

    proptest! {
        #[test]
        fn a_batch_reads_as_written(
            commands in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..40), 0..8),
        ) {
            let given: Vec<Command> = commands
                .into_iter()
                .map(|bytes| Command::new(bytes).unwrap())
                .collect();
            let batch = Batch::fill(&mut given.clone().into());
            prop_assert!(batch.commands().eq(&given));
            prop_assert_eq!(read(&written(&batch)), Ok(batch));
        }

        #[test]
        fn decoding_any_bytes_is_total_and_exact(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(section) = Section::unpack(&bytes) {
                prop_assert_eq!(section.packed(), &bytes);
            }
            if let Ok(batch) = read(&bytes) {
                prop_assert_eq!(written(&batch), bytes.clone());
            }
            // What is packed well may be no commands all the same.
            if let Ok(section) = Section::unpack(&pack(&bytes)) {
                prop_assert_eq!(plain(section.commands()), bytes);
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
