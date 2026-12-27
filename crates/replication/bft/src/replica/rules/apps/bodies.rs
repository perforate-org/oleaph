//! The bodies of the apps a shard has installed, and the parts of those
//! its controllers are sending.
//!
//! The head of a shard's state names the version of each app by the digest
//! of its body alone. On a crash fault tolerant shard a replica that lacks
//! a body fetches it from the meta shard; a Byzantine fault tolerant
//! shard's committee has no such record it may trust, so the ledger holds
//! the bodies itself: every member keeps the same, and one that takes the
//! state from the others takes them with it.
//!
//! A body may be larger than a block carries at once. A controller sends
//! it as the Internet Computer takes a chunked module: each part in a
//! command of its own ([`Install::Part`]), then the list that puts them
//! together ([`Install::Assembly`]). The ledger reads the list as the
//! install of the whole body, so the shard switches at one version, and
//! only if it holds every part. Before the list, the controller has every
//! member make the body ready ([`Install::Preparation`]), and asks each
//! whether it has: how long a member takes is its own, so it may not
//! change what the ledger holds. A part no list named for [`LOOSE_FOR`] is
//! dropped, and a body of no version an app keeps is too.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Command, Debut, Digest, Install, Measure, Sizes};

use super::super::Disallowed;
use crate::replica::pieces::{Handed, Piece};
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// The most bytes of each piece of a body kept: those of a part, so that a
/// checkpoint hands one on as one chunk.
const PART: usize = Install::PART;

/// The most bytes the parts no list named yet hold together: two bodies as
/// large as one may be.
const LOOSE: usize = 134_217_728;

/// How long a part no list named is kept, in nanoseconds of the ledger's
/// clock: an hour.
const LOOSE_FOR: u64 = 3_600_000_000_000;

/// Bytes a checkpoint hands over once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stocked {
    bytes: Arc<[u8]>,
    handed: Handed,
}

impl Stocked {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.into(),
            handed: Handed::default(),
        }
    }

    fn cut(&mut self) -> Piece {
        self.handed.cut(|| self.bytes.to_vec())
    }
}

/// A part no list named yet, and when it is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Loose {
    part: Stocked,
    until: Time,
}

/// The bodies of a shard's apps, and the parts of those to come.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Bodies {
    loose: BTreeMap<Digest, Loose>,
    /// Each body in pieces of [`PART`] bytes, the last one shorter.
    kept: BTreeMap<Digest, Vec<Stocked>>,
}

impl Bodies {
    /// An empty one.
    pub(super) const fn new() -> Self {
        Self {
            loose: BTreeMap::new(),
            kept: BTreeMap::new(),
        }
    }

    /// Drops the parts no list named by `now`.
    pub(super) fn advance(&mut self, now: Time) {
        self.loose.retain(|_, loose| loose.until > now);
    }

    /// What the shard applies for `command`, at `now`: a part is taken in
    /// and changes nothing else, a body to make ready is begun on apart
    /// from the ledger and changes nothing, a list is the install of the body it puts
    /// together, whose parts it takes off, and any other command is as it
    /// was. The body of an app it installs is kept.
    ///
    /// # Errors
    ///
    /// Why the part or the body is not taken. Nothing changed then.
    pub(super) fn read(&mut self, command: Command, now: Time) -> Result<Command, Disallowed> {
        let Command::Install(install) = command else {
            return Ok(command);
        };
        let whole = match install {
            Install::Part(bytes) => {
                self.take(&bytes, now)?;
                return Ok(Command::Tick);
            }
            Install::Assembly { app, debut, parts } => {
                let body = self.assemble(&parts)?;
                match debut {
                    Debut::Live => Install::App { app, body },
                    Debut::Trial => Install::Trial { app, body },
                }
            }
            Install::Preparation(parts) => {
                let body = self.whole(&parts)?;
                // The controller asks later how far each member is.
                let _begun = oleaph_storage::prepare(Digest::component(&body), body.into());
                return Ok(Command::Tick);
            }
            Install::App { .. } | Install::Trial { .. } | _ => install,
        };
        if let Install::App { body, .. } | Install::Trial { body, .. } = &whole {
            let length = u64::try_from(body.len()).unwrap_or(u64::MAX);
            Sizes::DEFAULT
                .admit(Measure::Body(length))
                .map_err(Disallowed::new)?;
            self.keep(body);
        }
        Ok(Command::Install(whole))
    }

    /// Takes in a part, or keeps one it has for longer.
    fn take(&mut self, bytes: &[u8], now: Time) -> Result<(), Disallowed> {
        if bytes.is_empty() || bytes.len() > PART {
            return Err(Disallowed::new(format_args!(
                "a part of an app's body holds 1 to {PART} bytes"
            )));
        }
        let until = Time::new(now.get().saturating_add(LOOSE_FOR));
        let digest = Digest::component(bytes);
        if let Some(loose) = self.loose.get_mut(&digest) {
            loose.until = until;
            return Ok(());
        }
        let held = self
            .loose
            .values()
            .map(|loose| loose.part.bytes.len())
            .fold(bytes.len(), usize::saturating_add);
        if held > LOOSE {
            return Err(Disallowed::new(format_args!(
                "the parts of apps' bodies not installed yet hold {LOOSE} bytes at most"
            )));
        }
        let part = Stocked::new(bytes);
        drop(self.loose.insert(digest, Loose { part, until }));
        Ok(())
    }

    /// The body `parts` make, in their order, which it takes off.
    fn assemble(&mut self, parts: &[Digest]) -> Result<Vec<u8>, Disallowed> {
        let body = self.whole(parts)?;
        for digest in parts {
            drop(self.loose.remove(digest));
        }
        Ok(body)
    }

    /// The body `parts` make, in their order, which it goes on holding.
    fn whole(&self, parts: &[Digest]) -> Result<Vec<u8>, Disallowed> {
        // The parts are found before any is copied: a list may name one
        // many times over.
        let mut found = Vec::new();
        let mut length = 0_u64;
        for digest in parts {
            let loose = self
                .loose
                .get(digest)
                .ok_or_else(|| Disallowed::new(format_args!("no part {} is held", digest.hex())))?;
            let more = u64::try_from(loose.part.bytes.len()).unwrap_or(u64::MAX);
            length = length.saturating_add(more);
            Sizes::DEFAULT
                .admit(Measure::Body(length))
                .map_err(Disallowed::new)?;
            found.push(Arc::clone(&loose.part.bytes));
        }
        Ok(found.concat())
    }

    /// Keeps `body`, unless it has it.
    fn keep(&mut self, body: &[u8]) {
        let _kept = self
            .kept
            .entry(Digest::component(body))
            .or_insert_with(|| body.chunks(PART).map(Stocked::new).collect());
    }

    /// Drops the bodies of none of `installed`, the versions the shard's
    /// apps keep.
    pub(super) fn clear_but(&mut self, installed: &[Digest]) {
        self.kept.retain(|digest, _| installed.contains(digest));
    }

    /// The bodies of a shard split off this one's: the bodies of its apps,
    /// which are the same, and none of the parts, which their senders
    /// send again.
    pub(super) fn split_off(&self) -> Self {
        let mut kept = self.kept.clone();
        // The new shard's checkpoints handed nothing over yet.
        for piece in kept.values_mut().flatten() {
            piece.handed = Handed::default();
        }
        Self {
            loose: BTreeMap::new(),
            kept,
        }
    }

    /// Keeps the bodies `other` keeps too.
    pub(super) fn join(&mut self, other: Self) {
        self.kept.extend(other.kept);
    }

    /// Writes `count u32 | until u64* | count u32 | pieces u32*`: when each
    /// loose part is dropped, and how many pieces each body has. The parts,
    /// then the pieces, come back to go apart, a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.loose.len())?;
        for loose in self.loose.values() {
            out.extend_from_slice(&loose.until.get().to_le_bytes());
        }
        put_count(out, self.kept.len())?;
        for pieces in self.kept.values() {
            put_count(out, pieces.len())?;
        }
        let loose = self.loose.values_mut().map(|loose| &mut loose.part);
        let pieces = self.kept.values_mut().flatten();
        Ok(loose.chain(pieces).map(Stocked::cut).collect())
    }

    /// Reads what [`Bodies::cut`] wrote off `reader`, taking each part and
    /// piece from `chunks` in turn. The process has the bodies from then
    /// on, for the calls of the apps.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or they are not in the order of their
    /// digests.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut bodies = Self::default();
        let mut untils = Vec::new();
        for _ in 0..read_count(reader)? {
            untils.push(Time::new(reader.read()?));
        }
        let mut counts = Vec::new();
        for _ in 0..read_count(reader)? {
            counts.push(read_count(reader)?);
        }
        for until in untils {
            let bytes = chunks.next().ok_or(DecodeError::Truncated)?;
            let digest = Digest::component(bytes);
            let last = bodies.loose.last_key_value();
            if last.is_some_and(|(last, _)| *last >= digest) {
                return Err(DecodeError::Invalid);
            }
            let part = Stocked::new(bytes);
            drop(bodies.loose.insert(digest, Loose { part, until }));
        }
        for count in counts {
            let mut body = Vec::new();
            for _ in 0..count {
                body.extend_from_slice(chunks.next().ok_or(DecodeError::Truncated)?);
            }
            let digest = Digest::component(&body);
            let last = bodies.kept.last_key_value();
            if last.is_some_and(|(last, _)| *last >= digest) {
                return Err(DecodeError::Invalid);
            }
            bodies.keep(&body);
            oleaph_storage::keep_module(digest, body.into());
        }
        Ok(bodies)
    }
}

#[cfg(test)]
mod tests;
