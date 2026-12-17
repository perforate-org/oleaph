//! The bodies of the Wasm components a shard's calls ran, by digest, and
//! the apps installed on the shard.
//!
//! A Lua script's body lies in a key of its first name's slot, which no
//! split cuts off from the keys the script touches. A Wasm procedure
//! declares ranges of keys, which belong to no slot, so its body cannot
//! lie among them: the shard keeps it beside its keys instead, as it
//! keeps its clock, and both halves of a split keep every body. A call
//! carries its body the first time a shard runs it, as a script's does;
//! an app's body comes with the [`Install`](super::install::Install)
//! that installs it, and both halves of a split keep every app.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::call::{Call, Digest, Kept};
use crate::command::install::{AppName, Fuel, Install, Writers};
use crate::command::install::{Destinations, Searchable};
use crate::command::outcall::{Outcall, OutcallId, Sent};
use crate::outcome::Abort;
use crate::version::Version;

/// The bodies a shard keeps, its apps and who may write it: see the
/// module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Procedures {
    bodies: BTreeMap<Digest, Arc<[u8]>>,
    apps: BTreeMap<AppName, Digest>,
    writers: Writers,
    fuel: Fuel,
    destinations: Destinations,
    searchable: Searchable,
    outbox: BTreeMap<OutcallId, Sent>,
}

impl Procedures {
    /// None kept, no apps, anyone may write, and calls run within the
    /// default fuel.
    pub(crate) const EMPTY: Self = Self {
        bodies: BTreeMap::new(),
        apps: BTreeMap::new(),
        writers: Writers::Anyone,
        fuel: Fuel::DEFAULT,
        destinations: Destinations::NONE,
        searchable: Searchable::Not,
        outbox: BTreeMap::new(),
    };

    /// `call` as it runs here, with the body it runs if the shard keeps
    /// it: a call of an app runs the version installed, and carries no
    /// body of its own.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when it calls an app the shard has not
    /// installed, and [`Abort::Misdigested`] when it calls an app and
    /// carries a body.
    pub(crate) fn resolve<'call>(
        &self,
        call: &'call Call,
    ) -> Result<(Cow<'call, Call>, Kept<'_>), Abort> {
        let (call, digest) = call.installed(|app| self.apps.get(app).copied())?;
        Ok((call, Kept::new(self.get(digest), self.fuel)))
    }

    /// How many instructions a call may run.
    pub(crate) const fn fuel(&self) -> Fuel {
        self.fuel
    }

    /// Where the shard's apps may call out to.
    pub(crate) const fn destinations(&self) -> &Destinations {
        &self.destinations
    }

    /// Whether the shard's replicas index its values for search.
    pub(crate) const fn searchable(&self) -> Searchable {
        self.searchable
    }

    /// Who may write the shard's keys.
    pub(crate) const fn writers(&self) -> Writers {
        self.writers
    }

    /// The apps installed, each with the digest of its version.
    pub(crate) fn apps(&self) -> impl Iterator<Item = (&AppName, Digest)> {
        self.apps.iter().map(|(app, digest)| (app, *digest))
    }

    /// Makes the change `install` says.
    pub(crate) fn install(&mut self, install: Install) {
        match install {
            Install::App { app, body } => {
                let digest = Digest::of(&body);
                self.keep(digest, &body);
                let _was = self.apps.insert(app, digest);
            }
            Install::Removal(app) => {
                let _was = self.apps.remove(&app);
            }
            Install::Writers(writers) => self.writers = writers,
            Install::Fuel(fuel) => self.fuel = fuel,
            Install::Destinations(destinations) => self.destinations = destinations,
            Install::Searchable(searchable) => self.searchable = searchable,
        }
    }

    /// Keeps `outcalls`, which a call of `app` applied at `at` asked for,
    /// until they are answered.
    pub(crate) fn send(&mut self, at: Version, app: &AppName, outcalls: Vec<Outcall>) {
        for (index, outcall) in (0_u32..).zip(outcalls) {
            let _new = self
                .outbox
                .insert(OutcallId::new(at, index), Sent::new(app.clone(), outcall));
        }
    }

    /// Takes the outcall `id` out of the outbox: what it was, if it was
    /// there.
    pub(crate) fn answered(&mut self, id: OutcallId) -> Option<Sent> {
        self.outbox.remove(&id)
    }

    /// The outcalls awaiting answers, in the order they were asked for.
    pub(crate) fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.outbox.iter().map(|(id, sent)| (*id, sent))
    }

    /// What the half of a split from `at` on keeps: every body and app,
    /// and the outcalls whose handlers' first keys lie there, which this
    /// half then no longer awaits.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let (kept, moved): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.outbox)
            .into_iter()
            .partition(|(_, sent)| sent.outcall().home().is_none_or(|home| home < at));
        self.outbox = kept;
        Self {
            outbox: moved,
            ..self.clone()
        }
    }

    /// The body of `digest`, if kept.
    pub(crate) fn get(&self, digest: Digest) -> Option<&[u8]> {
        self.bodies.get(&digest).map(AsRef::as_ref)
    }

    /// Keeps `body` as the body of `digest`, unless it keeps one already.
    pub(crate) fn keep(&mut self, digest: Digest, body: &[u8]) {
        let _kept = self.bodies.entry(digest).or_insert_with(|| body.into());
    }

    /// Writes `count u32 | (digest [20] | body)*`, in digest order, each
    /// body length prefixed, then `count u32 | (app | digest [20])*` in
    /// name order, then who may write, as [`Writers`] encodes it, the
    /// fuel of a call, where apps may call out to, as [`Destinations`]
    /// encodes them, whether replicas index values, as [`Searchable`]
    /// encodes it, and `count u32 | (id | sent)*` in id order.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.bodies.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        let mut buffer = Vec::new();
        for (digest, body) in &self.bodies {
            buffer.clear();
            buffer.extend_from_slice(digest.bytes());
            put_bytes(&mut buffer, body).map_err(io::Error::other)?;
            out.write_all(&buffer)?;
        }
        buffer.clear();
        let apps = u32::try_from(self.apps.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&apps.to_le_bytes());
        for (app, digest) in &self.apps {
            app.encode(&mut buffer).map_err(io::Error::other)?;
            buffer.extend_from_slice(digest.bytes());
        }
        self.writers.encode(&mut buffer);
        self.fuel.encode(&mut buffer);
        self.destinations
            .encode(&mut buffer)
            .map_err(io::Error::other)?;
        self.searchable.encode(&mut buffer);
        let outbox = u32::try_from(self.outbox.len()).map_err(io::Error::other)?;
        buffer.extend_from_slice(&outbox.to_le_bytes());
        for (id, sent) in &self.outbox {
            id.encode(&mut buffer);
            sent.encode(&mut buffer).map_err(io::Error::other)?;
        }
        out.write_all(&buffer)
    }

    /// Reads what [`Procedures::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the digests or the apps are out of
    /// order, a digest is not its body's, or an app's is not one kept.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut bodies = BTreeMap::new();
        let mut last = None;
        for _ in 0..reader.read::<u32>()? {
            let digest = Digest::new(reader.read()?);
            let body = reader.bytes()?;
            if last.is_some_and(|last| last >= digest) || Digest::of(body) != digest {
                return Err(DecodeError::Invalid);
            }
            last = Some(digest);
            let _new = bodies.insert(digest, Arc::from(body));
        }
        let mut apps: BTreeMap<AppName, Digest> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let app = AppName::decode(reader)?;
            let digest = Digest::new(reader.read()?);
            let in_order = apps
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || !bodies.contains_key(&digest) {
                return Err(DecodeError::Invalid);
            }
            let _new = apps.insert(app, digest);
        }
        let writers = Writers::decode(reader)?;
        let fuel = Fuel::decode(reader)?;
        let destinations = Destinations::decode(reader)?;
        let searchable = Searchable::decode(reader)?;
        let mut outbox: BTreeMap<OutcallId, Sent> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = OutcallId::decode(reader)?;
            if outbox
                .last_key_value()
                .is_some_and(|(before, _)| *before >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let _new = outbox.insert(id, Sent::decode(reader)?);
        }
        Ok(Self {
            bodies,
            apps,
            writers,
            fuel,
            destinations,
            searchable,
            outbox,
        })
    }
}

#[cfg(test)]
mod tests;
