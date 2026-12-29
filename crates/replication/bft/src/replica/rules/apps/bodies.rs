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
//! change what the ledger holds.
//!
//! Apps built with one SDK have the parts of its engines in common
//! ([`Manifest::of`]), so the ledger keeps each part once,
//! packed as it came, however many bodies it is of, and a controller sends
//! only those the shard lacks, which it is told with [`Bodies::lacked`]. A
//! part stays while it is of the body of a version an app keeps, or until
//! [`LOOSE_FOR`] after a controller last sent it or had a body of it made
//! ready: an engine goes with the last app of it. One that comes packed over
//! another that the shard holds keeps that one for as long.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{
    Backed, Command, Debut, Digest, HeldModules, Install, Lacked, Manifest, Measure, Packed, Sizes,
};

use self::making::Making;
use super::super::Disallowed;
use crate::replica::pieces::{Handed, Piece};
use crate::view::Time;
use crate::wire::{put_count, read_count};

mod making;

/// The most bytes the parts no body installed is of hold together, packed:
/// two bodies as large as one may be, if they do not pack.
const LOOSE: usize = 134_217_728;

/// How long a part that no body installed is of is kept, in nanoseconds of
/// the ledger's clock: an hour.
const LOOSE_FOR: u64 = 3_600_000_000_000;

/// A part, which a checkpoint hands over once, as one chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stocked {
    packed: Packed,
    handed: Handed,
}

impl Stocked {
    fn new(packed: Packed) -> Self {
        Self {
            packed,
            handed: Handed::default(),
        }
    }

    fn cut(&mut self) -> Piece {
        self.handed.cut(|| self.packed.bytes().to_vec())
    }
}

/// The parts of a body, in their order. The process has the body meanwhile:
/// nothing else does whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed {
    parts: Vec<Digest>,
    _held: HeldModules,
}

impl Listed {
    /// Of the body of `digest`.
    fn new(digest: Digest, parts: Vec<Digest>) -> Self {
        Self {
            parts,
            _held: HeldModules::of([digest]),
        }
    }
}

/// The bodies of a shard's apps, and the parts of those to come.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Bodies {
    /// Each part of a body kept, and each loose one, by its digest.
    parts: BTreeMap<Digest, Stocked>,
    /// Until when each part is kept though no body kept be of it.
    loose: BTreeMap<Digest, Time>,
    /// The parts of each body, in their order.
    kept: BTreeMap<Digest, Listed>,
    /// The body last told to be made ready, while its parts are loose.
    making: Making,
}

impl Bodies {
    /// An empty one.
    pub(super) const fn new() -> Self {
        Self {
            parts: BTreeMap::new(),
            loose: BTreeMap::new(),
            kept: BTreeMap::new(),
            making: Making::NONE,
        }
    }

    /// Drops the parts of no body kept that were loose until `now`.
    pub(super) fn advance(&mut self, now: Time) {
        let held = self.loose.len();
        self.loose.retain(|_, until| *until > now);
        if self.loose.len() != held {
            self.sweep();
        }
    }

    /// Drops the parts that are neither loose nor of a body kept, nor what
    /// one of those is packed over.
    fn sweep(&mut self) {
        let named = self
            .kept
            .values()
            .flat_map(|body| &body.parts)
            .chain(self.loose.keys());
        let mut used: BTreeSet<Digest> = named.copied().collect();
        let bases: Vec<_> = used.iter().filter_map(|part| self.base(*part)).collect();
        used.extend(bases);
        self.parts.retain(|digest, _| used.contains(digest));
        let loose = &self.loose;
        self.making.keep_while(|part| loose.contains_key(part));
    }

    /// What the part of `digest` is packed over, if it is held and over one.
    fn base(&self, digest: Digest) -> Option<Digest> {
        self.parts.get(&digest)?.packed.base()
    }

    /// The part of `digest`, packed as it is held.
    pub(super) fn part(&self, digest: Digest) -> Option<Packed> {
        let part = self.parts.get(&digest)?;
        Some(part.packed.clone())
    }

    /// Which of `parts`, those of the next version of an app, are not held,
    /// each with the one to pack it over: of the version `installed`, if
    /// there is one.
    pub(super) fn lacked(&self, parts: &[Digest], installed: Option<Digest>) -> Vec<Lacked> {
        let before = installed.and_then(|version| self.kept.get(&version));
        Lacked::of(
            parts,
            before.map_or(&[], |body| &body.parts),
            |part| self.parts.contains_key(&part),
            |part| Some(self.base(part).unwrap_or(part)),
        )
    }

    /// `packed`, with what it is packed over.
    fn backed(&self, packed: Packed) -> Result<Backed, Disallowed> {
        Backed::found(packed, |base| Ok(self.part(base)))?
            .ok_or_else(|| Disallowed::new("what a part is packed over is not held"))
    }

    /// What the shard applies for `command`, at `now`: a part is taken in
    /// and changes nothing else, a body to make ready is begun on apart
    /// from the ledger and changes nothing but how long its parts are kept,
    /// a list is the install of the body it puts together, whose parts are
    /// loose no more, and any other command is as it was. The body of an
    /// app it installs is kept.
    ///
    /// # Errors
    ///
    /// Why the part or the body is not taken. Nothing changed then.
    pub(super) fn read(&mut self, command: Command, now: Time) -> Result<Command, Disallowed> {
        let Command::Install(install) = command else {
            return Ok(command);
        };
        Ok(match install {
            Install::Part(packed) => {
                self.take(packed, now)?;
                Command::Tick
            }
            Install::Assembly {
                app,
                debut,
                manifest,
            } => {
                let body = self.whole(&manifest)?;
                for digest in manifest.parts() {
                    let _until = self.loose.remove(digest);
                }
                self.list(&manifest);
                self.sweep();
                Command::Install(match debut {
                    Debut::Live => Install::App { app, body },
                    Debut::Trial => Install::Trial { app, body },
                })
            }
            Install::Preparation(manifest) => {
                self.begin(&manifest)?;
                // Until they are put together, no app may take them along
                // that has them in common and goes.
                for digest in manifest.parts() {
                    let _until = self.loose.insert(*digest, until(now));
                }
                Command::Tick
            }
            Install::App { ref body, .. } | Install::Trial { ref body, .. } => {
                let length = u64::try_from(body.len()).unwrap_or(u64::MAX);
                Sizes::DEFAULT
                    .admit(Measure::Body(length))
                    .map_err(Disallowed::new)?;
                self.keep(body);
                Command::Install(install)
            }
            other @ (Install::Removal(_) | _) => Command::Install(other),
        })
    }

    /// Begins to make the body of `manifest` ready, unless it was the last
    /// begun on.
    fn begin(&mut self, manifest: &Manifest) -> Result<(), Disallowed> {
        if !self.making.is_of(manifest) {
            let parts = self.found(manifest)?;
            self.making = Making::begin(manifest.clone(), parts).map_err(Disallowed::new)?;
        }
        Ok(())
    }

    /// Waits until the body last told to be made ready is.
    #[cfg(test)]
    pub(super) fn wait(&self) {
        self.making.wait();
    }

    /// Takes in a part, as [`Bodies::read`] does one of a controller, if
    /// `manifest` names it.
    ///
    /// # Errors
    ///
    /// Why it is not taken. Nothing changed then.
    pub(super) fn take_of(
        &mut self,
        manifest: &Manifest,
        packed: Packed,
        now: Time,
    ) -> Result<(), Disallowed> {
        let digest = self.digest(&packed)?;
        if !manifest.parts().contains(&digest) {
            return Err(Disallowed::new("the version has no such part"));
        }
        self.stock(digest, packed, now)
    }

    /// Takes in a part, or keeps one it has for longer.
    fn take(&mut self, packed: Packed, now: Time) -> Result<(), Disallowed> {
        self.stock(self.digest(&packed)?, packed, now)
    }

    /// The digest of what `packed` holds.
    fn digest(&self, packed: &Packed) -> Result<Digest, Disallowed> {
        let part = self.backed(packed.clone())?.unpack();
        Ok(Digest::component(&part.map_err(Disallowed::new)?))
    }

    fn stock(&mut self, digest: Digest, packed: Packed, now: Time) -> Result<(), Disallowed> {
        if !self.loose.contains_key(&digest) {
            let held = self
                .loose
                .keys()
                .filter_map(|loose| self.parts.get(loose))
                .map(|part| part.packed.bytes().len())
                .fold(packed.bytes().len(), usize::saturating_add);
            if held > LOOSE {
                return Err(Disallowed::new(format_args!(
                    "the parts of apps' bodies not installed yet hold {LOOSE} bytes at most"
                )));
            }
        }
        let _until = self.loose.insert(digest, until(now));
        let _part = self
            .parts
            .entry(digest)
            .or_insert_with(|| Stocked::new(packed));
        Ok(())
    }

    /// Keeps the parts `manifest` names while its body is kept.
    fn list(&mut self, manifest: &Manifest) {
        let _kept = self
            .kept
            .entry(manifest.body())
            .or_insert_with(|| Listed::new(manifest.body(), manifest.parts().to_vec()));
    }

    /// The body `manifest` says the parts of, if they make it.
    fn whole(&self, manifest: &Manifest) -> Result<Vec<u8>, Disallowed> {
        if let Some(made) = self.making.body(manifest) {
            return Ok(made.map_err(Disallowed::new)?.to_vec());
        }
        manifest
            .make(self.found(manifest)?, &Sizes::DEFAULT)
            .map_err(Disallowed::new)
    }

    /// The parts `manifest` names, if all are held.
    fn found(&self, manifest: &Manifest) -> Result<Vec<Backed>, Disallowed> {
        let found = manifest.parts().iter().map(|digest| {
            let part = self
                .part(*digest)
                .ok_or_else(|| Disallowed::new(format_args!("no part {} is held", digest.hex())))?;
            self.backed(part)
        });
        found.collect()
    }

    /// Keeps `body`, unless it has it, in parts packed as every member
    /// packs them.
    fn keep(&mut self, body: &[u8]) {
        let (manifest, parts) = Manifest::of(body);
        for (digest, part) in manifest.parts().iter().zip(parts) {
            let _part = self
                .parts
                .entry(*digest)
                .or_insert_with(|| Stocked::new(Packed::plain(part)));
        }
        self.list(&manifest);
    }

    /// Drops the bodies of none of `installed`, the versions the shard's
    /// apps keep.
    pub(super) fn clear_but(&mut self, installed: &[Digest]) {
        self.kept.retain(|digest, _| installed.contains(digest));
        self.sweep();
    }

    /// The bodies of a shard split off this one's: the bodies of its apps,
    /// which are the same, and none of the loose parts, which their senders
    /// send again.
    pub(super) fn split_off(&self) -> Self {
        let mut split = Self {
            parts: self.parts.clone(),
            loose: BTreeMap::new(),
            kept: self.kept.clone(),
            making: Making::NONE,
        };
        split.sweep();
        // The new shard's checkpoints handed nothing over yet.
        for part in split.parts.values_mut() {
            part.handed = Handed::default();
        }
        split
    }

    /// Keeps the bodies `other` keeps too.
    pub(super) fn join(&mut self, other: Self) {
        for (digest, part) in other.parts {
            let _part = self.parts.entry(digest).or_insert(part);
        }
        for (digest, body) in other.kept {
            let _kept = self.kept.entry(digest).or_insert(body);
        }
        self.sweep();
    }

    /// Writes `count u32 | digest* | count u32 | (digest | until u64)* |
    /// count u32 | (digest | count u32 | digest*)*`: the parts, until when
    /// each loose one is kept, and the parts of each body. The parts come
    /// back to go apart, a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_digests(out, self.parts.keys())?;
        put_count(out, self.loose.len())?;
        for (digest, until) in &self.loose {
            digest.encode(out);
            out.extend_from_slice(&until.get().to_le_bytes());
        }
        put_count(out, self.kept.len())?;
        for (digest, body) in &self.kept {
            digest.encode(out);
            put_digests(out, body.parts.iter())?;
        }
        Ok(self.parts.values_mut().map(Stocked::cut).collect())
    }

    /// Reads what [`Bodies::cut`] wrote off `reader`, taking each part from
    /// `chunks` in turn. The process has the bodies from then on, for the
    /// calls of the apps.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, the parts, the loose ones or the bodies are
    /// not in the order of their digests, or a loose part or a body is not
    /// that of its digest.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut bodies = Self::default();
        for digest in read_digests(reader)? {
            let packed = Packed::kept(chunks.next().ok_or(DecodeError::Truncated)?);
            put_last(&mut bodies.parts, digest, Stocked::new(packed))?;
        }
        for _ in 0..read_count(reader)? {
            let digest = Digest::decode(reader)?;
            let part = bodies.part(digest).ok_or(DecodeError::Invalid)?;
            let part = bodies.backed(part).map_err(|_| DecodeError::Invalid)?;
            let part = part.unpack().map_err(|_| DecodeError::Invalid)?;
            if !digest.names_component(&part) {
                return Err(DecodeError::Invalid);
            }
            put_last(&mut bodies.loose, digest, Time::new(reader.read()?))?;
        }
        for _ in 0..read_count(reader)? {
            let digest = Digest::decode(reader)?;
            let parts = read_digests(reader)?;
            let manifest = Manifest::new(digest, parts.clone());
            let body = bodies.whole(&manifest).map_err(|_| DecodeError::Invalid)?;
            put_last(&mut bodies.kept, digest, Listed::new(digest, parts))?;
            oleaph_storage::keep_module(digest, body.into());
        }
        Ok(bodies)
    }
}

/// Until when a part sent or named at `now` is kept.
const fn until(now: Time) -> Time {
    Time::new(now.get().saturating_add(LOOSE_FOR))
}

/// Puts `value` in `map` as `digest`, which is past all others in it.
fn put_last<T>(map: &mut BTreeMap<Digest, T>, digest: Digest, value: T) -> Result<(), DecodeError> {
    if map
        .last_key_value()
        .is_some_and(|(last, _)| *last >= digest)
    {
        return Err(DecodeError::Invalid);
    }
    drop(map.insert(digest, value));
    Ok(())
}

/// Appends `count u32 | digest*`.
fn put_digests<'d>(
    out: &mut Vec<u8>,
    digests: impl ExactSizeIterator<Item = &'d Digest>,
) -> io::Result<()> {
    put_count(out, digests.len())?;
    for digest in digests {
        digest.encode(out);
    }
    Ok(())
}

/// Reads what [`put_digests`] wrote.
fn read_digests(reader: &mut Reader<'_>) -> Result<Vec<Digest>, DecodeError> {
    let mut digests = Vec::new();
    for _ in 0..read_count(reader)? {
        digests.push(Digest::decode(reader)?);
    }
    Ok(digests)
}

#[cfg(test)]
mod tests;
