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
//!
//! Where spaces share the shard, each has apps of its own. A body stays while
//! one of any of them is of it, and the shard writes down in the keys of each
//! space what the bodies of its apps are made of ([`Makeup`]): that goes
//! where the space goes, so that the shard that takes it knows what parts it
//! has to have.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{
    Backed, Command, Digest, HeldModules, Install, Lacked, Manifest, Measure, Packed, Prefix, Sizes,
};

use self::making::Making;
use super::super::Disallowed;
use super::super::makeup::Makeup;
use crate::replica::pieces::{Handed, Piece};
use crate::view::Time;
use crate::wire::{put_count, read_count};

mod making;

/// Whether a shard has something left to do for what it is brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owed {
    Something,
    /// It did all that is asked.
    Nothing,
}

/// The most bytes the parts no body installed is of hold together, packed:
/// two bodies as large as one may be, if they do not pack.
const LOOSE: usize = 134_217_728;

/// The most of those one space that shares the shard may have sent.
const LOOSE_OF_ONE: usize = LOOSE >> 2;

/// How long a part that no body installed is of is kept, in nanoseconds of
/// the ledger's clock: an hour.
const LOOSE_FOR: u64 = 3_600_000_000_000;

/// For how long a body that was begun on is not begun on again for whoever
/// brings a version by a token, in nanoseconds: a minute.
const BEGUN_FOR: u64 = 60_000_000_000;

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

/// How a part is kept though no body kept be of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Loose {
    until: Time,
    /// The space that shares the shard whose it is, if it is of one's.
    of: Option<Prefix>,
}

/// A body some app is of. The process has it meanwhile: nothing else does
/// whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    /// Its parts, in their order.
    parts: Vec<Digest>,
    /// The bytes of it all.
    bytes: u64,
    /// The spaces that share the shard which have such an app, and `None` if
    /// the shard has one of its own.
    of: BTreeSet<Option<Prefix>>,
    _held: HeldModules,
}

/// The bodies of a shard's apps, and the parts of those to come.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Bodies {
    /// Each part of a body kept, and each loose one, by its digest.
    parts: BTreeMap<Digest, Stocked>,
    /// The parts kept though no body kept be of them.
    loose: BTreeMap<Digest, Loose>,
    kept: BTreeMap<Digest, Kept>,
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
        self.loose.retain(|_, loose| loose.until > now);
        if self.loose.len() != held {
            self.sweep();
        }
    }

    /// Drops the parts that are neither loose nor of a body kept, nor what
    /// one of those is packed over.
    fn sweep(&mut self) {
        let kept = self.kept.values().flat_map(|kept| &kept.parts);
        let named = kept.chain(self.loose.keys());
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
            before.map_or(&[], |kept| kept.parts.as_slice()),
            |part| self.parts.contains_key(&part),
            |part| Some(self.base(part).unwrap_or(part)),
        )
    }

    /// `packed`, with what it is packed over.
    fn backed(&self, packed: Packed) -> Result<Backed, Disallowed> {
        Backed::found(packed, |base| Ok(self.part(base)))?
            .ok_or_else(|| Disallowed::new("what a part is packed over is not held"))
    }

    /// The bytes of the body that `install` has put together, whole; none if it
    /// does not.
    ///
    /// # Errors
    ///
    /// When a part of it is not held, or says no length.
    pub(super) fn weigh(&self, install: &Install) -> Result<usize, Disallowed> {
        match install {
            Install::App { body, .. } | Install::Trial { body, .. } => Ok(body.len()),
            Install::Assembly { manifest, .. } | Install::Preparation(manifest) => {
                let parts = self.found(manifest)?;
                parts.iter().try_fold(0_usize, |bytes, part| {
                    let more = part.length().map_err(Disallowed::new)?;
                    Ok(bytes.saturating_add(more))
                })
            }
            Install::Part(_) | _ => Ok(0),
        }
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
        match command {
            Command::Install(Install::Within { area, install }) => {
                let install = self.take_in(*install, (Some(&area), now))?;
                let install = install.map(Box::new);
                Ok(install.map_or(Command::Tick, |install| {
                    Command::Install(Install::Within { area, install })
                }))
            }
            Command::Install(install) => {
                let install = self.take_in(install, (None, now))?;
                Ok(install.map_or(Command::Tick, Command::Install))
            }
            other @ (Command::Tick | _) => Ok(other),
        }
    }

    /// What the shard applies for `install`, at `now`, of the apps of `area` or
    /// its own, as [`Bodies::read`]: `None` when it changes nothing else.
    fn take_in(
        &mut self,
        install: Install,
        (area, now): (Option<&Prefix>, Time),
    ) -> Result<Option<Install>, Disallowed> {
        Ok(Some(match install {
            Install::Part(packed) => {
                self.take(packed, (area, now))?;
                return Ok(None);
            }
            Install::Assembly {
                app,
                debut,
                manifest,
            } => {
                let body = self.whole(&manifest)?;
                for digest in manifest.parts() {
                    let _loose = self.loose.remove(digest);
                }
                self.list(&manifest, &body);
                self.sweep();
                Install::of((app, body), debut)
            }
            Install::Preparation(manifest) => {
                self.begin(&manifest)?;
                // Until they are put together, no app may take them along
                // that has them in common and goes.
                for digest in manifest.parts() {
                    self.loosen(*digest, (area, now));
                }
                return Ok(None);
            }
            Install::App { ref body, .. }
            | Install::Trial { ref body, .. }
            | Install::Leaving { ref body, .. } => {
                let length = u64::try_from(body.len()).unwrap_or(u64::MAX);
                Sizes::DEFAULT
                    .admit(Measure::Body(length))
                    .map_err(Disallowed::new)?;
                self.keep(body);
                install
            }
            other @ (Install::Removal(_) | _) => other,
        }))
    }

    /// Keeps the part of `digest` for an hour from `now`, as one of `area` if
    /// it is of none yet.
    fn loosen(&mut self, digest: Digest, (area, now): (Option<&Prefix>, Time)) {
        let until = until(now);
        let of = area.cloned();
        let loose = self.loose.entry(digest).or_insert(Loose { until, of });
        loose.until = until;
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
        self.admit((digest, packed), (None, now))
    }

    /// Whether `install`, which `manifest` is of, has something for these to do:
    /// a part of it that they lack, or a body to begin on that they did not
    /// just begin on. Any other install does.
    ///
    /// # Errors
    ///
    /// Why it is not taken.
    pub(super) fn wants(
        &self,
        install: &Install,
        manifest: &Manifest,
        now: Time,
    ) -> Result<Owed, Disallowed> {
        let is_done = match install {
            Install::Part(packed) => {
                let digest = self.digest(packed)?;
                if !manifest.parts().contains(&digest) {
                    return Err(Disallowed::new("the version has no such part"));
                }
                self.parts.contains_key(&digest)
            }
            Install::Preparation(_) => {
                let lately = until(now).get().saturating_sub(BEGUN_FOR);
                let is_begun = |part| {
                    let loose = self.loose.get(part);
                    loose.is_some_and(|loose| loose.until.get() > lately)
                };
                manifest.parts().iter().all(is_begun)
            }
            Install::App { .. } | _ => false,
        };
        if is_done {
            return Ok(Owed::Nothing);
        }
        self.weigh(install).map(|_weighed| Owed::Something)
    }

    /// Takes in a part, or keeps one it has for longer.
    fn take(&mut self, packed: Packed, of: (Option<&Prefix>, Time)) -> Result<(), Disallowed> {
        self.admit((self.digest(&packed)?, packed), of)
    }

    /// Holds the part of `digest`, if there is room for one more.
    fn admit(
        &mut self,
        (digest, packed): (Digest, Packed),
        of: (Option<&Prefix>, Time),
    ) -> Result<(), Disallowed> {
        if !self.loose.contains_key(&digest) {
            self.has_room(of.0, packed.bytes().len())?;
        }
        self.stock((digest, packed), of);
        Ok(())
    }

    /// Takes in a part of the space of `area`, which is on its way to the
    /// shard, at `now`: another shard kept as much for it, so it is held
    /// however many there are.
    ///
    /// # Errors
    ///
    /// Why it is not taken. Nothing changed then.
    pub(super) fn land(
        &mut self,
        packed: Packed,
        (area, now): (&Prefix, Time),
    ) -> Result<(), Disallowed> {
        let digest = self.digest(&packed)?;
        self.stock((digest, packed), (Some(area), now));
        Ok(())
    }

    /// The digest of what `packed` unpacks to.
    fn digest(&self, packed: &Packed) -> Result<Digest, Disallowed> {
        let part = self.backed(packed.clone())?.unpack();
        Ok(Digest::component(&part.map_err(Disallowed::new)?))
    }

    /// Holds the part of `digest`, a loose one from now on.
    fn stock(&mut self, (digest, packed): (Digest, Packed), of: (Option<&Prefix>, Time)) {
        self.loosen(digest, of);
        let _part = self
            .parts
            .entry(digest)
            .or_insert_with(|| Stocked::new(packed));
    }

    /// Refuses `more` bytes of loose parts of `area` when all of them, or its
    /// own, would hold more than they may.
    fn has_room(&self, area: Option<&Prefix>, more: usize) -> Result<(), Disallowed> {
        let own = area.map_or(LOOSE, |_| LOOSE_OF_ONE);
        let held = [
            (self.held_loose(|_| true), LOOSE),
            (self.held_loose(|of| of == area), own),
        ];
        let full = held
            .iter()
            .find(|(held, most)| held.saturating_add(more) > *most);
        full.map_or(Ok(()), |(_, most)| {
            Err(Disallowed::new(format_args!(
                "the parts of apps' bodies not installed yet hold {most} bytes at most"
            )))
        })
    }

    /// The bytes the loose parts hold, packed, that `counts` counts by the
    /// space they are of.
    fn held_loose(&self, counts: impl Fn(Option<&Prefix>) -> bool) -> usize {
        self.loose
            .iter()
            .filter(|(_, loose)| counts(loose.of.as_ref()))
            .filter_map(|(digest, _)| self.parts.get(digest))
            .map(|part| part.packed.bytes().len())
            .fold(0, usize::saturating_add)
    }

    /// Keeps the parts `manifest` names while its `body` is kept.
    fn list(&mut self, manifest: &Manifest, body: &[u8]) {
        let _kept = self.kept.entry(manifest.body()).or_insert_with(|| Kept {
            parts: manifest.parts().to_vec(),
            bytes: u64::try_from(body.len()).unwrap_or(u64::MAX),
            of: BTreeSet::new(),
            _held: HeldModules::of([manifest.body()]),
        });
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
        self.list(&manifest, body);
    }

    /// Goes by `installed`, the versions that the apps of `area` keep, or the
    /// shard's own: drops the bodies that no app is of.
    pub(super) fn clear_but(&mut self, area: Option<&Prefix>, installed: &[Digest]) {
        let area = area.cloned();
        for (digest, kept) in &mut self.kept {
            if installed.contains(digest) {
                let _new = kept.of.insert(area.clone());
            } else {
                let _had = kept.of.remove(&area);
            }
        }
        self.kept.retain(|_, kept| !kept.of.is_empty());
        self.sweep();
    }

    /// What the bodies of the apps of `area` are made of.
    pub(super) fn makeup(&self, area: &Prefix) -> Makeup {
        let area = Some(area.clone());
        let of = self.kept.iter().filter(|(_, kept)| kept.of.contains(&area));
        of.map(|(digest, kept)| (Manifest::new(*digest, kept.parts.clone()), kept.bytes))
            .collect()
    }

    /// Goes by `makeup`, what the bodies of the apps of `area` are made of
    /// from now on, which came from another shard: it keeps those too, and
    /// the process has them.
    ///
    /// # Errors
    ///
    /// When a part is not held, or they do not make the bodies. Nothing changed
    /// then.
    pub(super) fn settle(&mut self, area: &Prefix, makeup: &Makeup) -> Result<(), Disallowed> {
        let lacks = |manifest: &&Manifest| !self.kept.contains_key(&manifest.body());
        let made: Result<Vec<_>, _> = makeup
            .manifests()
            .filter(lacks)
            .map(|manifest| Ok((manifest, self.whole(manifest)?)))
            .collect();
        for (manifest, body) in made? {
            for part in manifest.parts() {
                let _loose = self.loose.remove(part);
            }
            self.list(manifest, &body);
            oleaph_storage::keep_module(manifest.body(), body.into());
        }
        let bodies: Vec<_> = makeup.manifests().map(Manifest::body).collect();
        self.clear_but(Some(area), &bodies);
        Ok(())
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
        for (digest, mut kept) in other.kept {
            if let Some(own) = self.kept.get_mut(&digest) {
                own.of.append(&mut kept.of);
            } else {
                let _none = self.kept.insert(digest, kept);
            }
        }
        self.sweep();
    }

    /// Writes `count u32 | digest* | count u32 | (digest | until u64 | space)* |
    /// count u32 | (digest | count u32 | digest* | count u32 | space*)*`: the
    /// parts, until when each loose one is kept and whose it is, and the parts
    /// of each body and whose apps are of it, each space as
    /// [`Prefix::put`] writes it. The parts come back to go apart, a chunk
    /// each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_digests(out, self.parts.keys())?;
        put_count(out, self.loose.len())?;
        for (digest, loose) in &self.loose {
            digest.encode(out);
            out.extend_from_slice(&loose.until.get().to_le_bytes());
            Prefix::put(loose.of.as_ref(), out)?;
        }
        put_count(out, self.kept.len())?;
        for (digest, kept) in &self.kept {
            digest.encode(out);
            put_digests(out, kept.parts.iter())?;
            put_count(out, kept.of.len())?;
            for area in &kept.of {
                Prefix::put(area.as_ref(), out)?;
            }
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
            let loose = Loose {
                until: Time::new(reader.read()?),
                of: Prefix::read(reader)?,
            };
            put_last(&mut bodies.loose, digest, loose)?;
        }
        for _ in 0..read_count(reader)? {
            let digest = Digest::decode(reader)?;
            let parts = read_digests(reader)?;
            let manifest = Manifest::new(digest, parts.clone());
            let body = bodies.whole(&manifest).map_err(|_| DecodeError::Invalid)?;
            let bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
            let of = read_areas(reader)?;
            put_last(
                &mut bodies.kept,
                digest,
                Kept {
                    parts,
                    bytes,
                    of,
                    _held: HeldModules::of([digest]),
                },
            )?;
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

/// Reads the spaces whose apps are of a body, in order, each once.
fn read_areas(reader: &mut Reader<'_>) -> Result<BTreeSet<Option<Prefix>>, DecodeError> {
    let mut areas = BTreeSet::new();
    for _ in 0..read_count(reader)? {
        let area = Prefix::read(reader)?;
        if areas.last().is_some_and(|last| *last >= area) {
            return Err(DecodeError::Invalid);
        }
        let _new = areas.insert(area);
    }
    Ok(areas)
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
