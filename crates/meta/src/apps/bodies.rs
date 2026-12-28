//! The bodies of the apps of crash fault tolerant spaces, as the meta
//! shard records them:
//!
//! ```text
//! module/<digest [u8; 32]> the manifest of the body
//! part/<digest [u8; 32]>  a part of a body, packed
//! over/<base><part>       nothing: the part is packed over the base, both by
//!                         their digests
//! ```
//!
//! until nothing needs it any more, which [`disuse`] tells.
//!
//! A body lies here in the parts its [`Manifest`] names, so what apps have
//! in common, such as the engine of their language, is kept once. Whoever
//! installs one sends only the parts the records lack: it names them all
//! first, and the meta shard's leader answers with those it is to send. One
//! that replaces a part of the version before goes packed over that, which
//! the sender asks for if it is not at hand.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::{Bound, ControlFlow};

use futures_util::future::try_join_all;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_data::Formats;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Allowance, AppName, Backed, Body, Debut, Digest, End, Install, KvStateOn, Lacked, Language,
    Manifest, Medium, Packed, Sizes, Unadmitted, Uncatalogued, Unmade, WriteBatch,
};

pub(crate) mod disuse;

use super::data::stand_ins::{self, Tenure};
use super::history::Act;
use super::{Installing, data};
use crate::{MetaError, Result, Space};

/// What the key of the body of a version begins with.
const MODULES: &[u8] = b"module/";
/// The first key after those.
const MODULES_END: &[u8] = b"module0";
/// What the key of a part of a body begins with.
const PARTS: &[u8] = b"part/";
/// What the key of the record that a part is packed over another begins with.
const OVER: &[u8] = b"over/";
/// How often one body is sent before it is given up: once to be told what
/// is lacking, once with that, and again if others changed the records.
const SENDS: usize = 4;

/// A version of an app on its way to the meta shard: what its body is made
/// of, and the parts its sender was told the records lack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consignment {
    app: AppName,
    debut: Debut,
    manifest: Manifest,
    parts: Vec<Packed>,
}

impl Consignment {
    /// The version that `install` gives an app, if it does: the app, the
    /// body, and whether the app runs it.
    pub(crate) fn version(install: &Install) -> Option<(&AppName, &[u8], Debut)> {
        match install {
            Install::App { app, body } => Some((app, body, Debut::Live)),
            Install::Trial { app, body } => Some((app, body, Debut::Trial)),
            Install::Removal(_) | _ => None,
        }
    }

    /// Sends `body`, as a version of `app` that `debut` says, through `send`:
    /// first what it is made of, then the parts that are lacking, which `send`
    /// goes on with, packed over those that `fetch` finds recorded. What `send`
    /// breaks with came of it: nothing when parts were lacking to the last.
    ///
    /// # Errors
    ///
    /// Those of `send` and `fetch`.
    pub async fn send<F, G, T, E>(
        (app, body, debut): (&AppName, &[u8], Debut),
        mut send: impl FnMut(Self) -> F + Send,
        fetch: impl Fn(Digest) -> G + Send + Sync,
    ) -> std::result::Result<Option<T>, E>
    where
        F: Future<Output = std::result::Result<ControlFlow<T, Vec<Lacked>>, E>> + Send,
        G: Future<Output = std::result::Result<Option<Packed>, E>> + Send,
        T: Send,
        E: Send,
    {
        let (manifest, parts) = Manifest::of(body);
        let mut lacking = Vec::new();
        let mut bases = BTreeMap::new();
        for _ in 0..SENDS {
            let named: BTreeSet<_> = lacking.iter().copied().filter_map(Lacked::base).collect();
            let unknown = named.into_iter().filter(|base| !bases.contains_key(base));
            let fetch = &fetch;
            let fetched = unknown.map(|base| async move {
                let part = fetch(base).await?;
                Ok::<_, E>(part.map(|part| (base, part)))
            });
            bases.extend(try_join_all(fetched).await?.into_iter().flatten());
            let answer = send(Self {
                app: app.clone(),
                debut,
                manifest: manifest.clone(),
                parts: Packed::each(&manifest.pick(&parts, &lacking, &bases)),
            });
            match answer.await? {
                ControlFlow::Continue(unkept) => lacking = unkept,
                ControlFlow::Break(ended) => return Ok(Some(ended)),
            }
        }
        Ok(None)
    }

    /// Has the meta shard install `body`, sent as [`Consignment::send`] does
    /// through `send`, which says what it answers, and `fetch`.
    ///
    /// # Errors
    ///
    /// Those of `send` and `fetch`, and [`MetaError::Contended`] when parts
    /// were lacking to the last.
    pub(crate) async fn deliver<F, G>(
        version: (&AppName, &[u8], Debut),
        mut send: impl FnMut(Self) -> F + Send,
        fetch: impl Fn(Digest) -> G + Send + Sync,
    ) -> Result<Installing>
    where
        F: Future<Output = Result<Installing>> + Send,
        G: Future<Output = Result<Option<Packed>>> + Send,
    {
        let send = |sent| {
            let answer = send(sent);
            async move {
                Ok(match answer.await? {
                    Installing::Lacking(parts) => ControlFlow::Continue(parts),
                    ended @ (Installing::Installed(_) | _) => ControlFlow::Break(ended),
                })
            }
        };
        let ended: Result<_> = Box::pin(Self::send(version, send, fetch)).await;
        ended?.ok_or(MetaError::Contended)
    }

    /// The app that it is a version of.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Whether the app is to run it.
    #[must_use]
    pub const fn debut(&self) -> Debut {
        self.debut
    }

    /// What its body is made of.
    #[must_use]
    pub const fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Those of the parts that it brings.
    #[must_use]
    pub fn parts(&self) -> &[Packed] {
        &self.parts
    }

    /// Its bytes, as whoever sends it to a node writes them.
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        Ok(bytes)
    }

    /// Reads what [`Consignment::to_bytes`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` are not one whole consignment.
    pub fn from_bytes(bytes: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let read = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(read)
    }

    /// The digest of the version's body.
    #[must_use]
    pub const fn body(&self) -> Digest {
        self.manifest.body()
    }

    /// The app, and the digest of the version's body.
    pub(crate) const fn names(&self) -> (&AppName, Digest) {
        (&self.app, self.manifest.body())
    }

    /// Whether it is a version of `app`.
    pub(crate) fn is_of(&self, app: &AppName) -> bool {
        self.app == *app
    }

    /// What it comes to in `space`, whose sizes are `sizes`, by the
    /// records `txn` reads.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub(crate) fn weigh(
        &self,
        txn: &mut impl Transaction,
        space: SpaceId,
        sizes: &Sizes,
    ) -> Result<Weighed> {
        let mut sent = BTreeMap::new();
        for part in &self.parts {
            // One that is none, or over none that is kept, is of no manifest,
            // so it is lacking still.
            if let Some(backed) = backed(txn, part.clone())?
                && let Ok(unpacked) = backed.unpack()
            {
                let _twice = sent.insert(Digest::component(&unpacked), (part.clone(), backed));
            }
        }
        let mut parts = Vec::new();
        let mut fresh = BTreeMap::new();
        let mut kept = BTreeSet::new();
        for digest in self.manifest.parts() {
            if let Some(part) = part(txn, *digest)? {
                let _twice = kept.insert(*digest);
                parts.extend(backed(txn, part)?);
            } else if let Some((part, backed)) = sent.get(digest) {
                parts.push(backed.clone());
                let _twice = fresh.insert(*digest, part.clone());
            }
        }
        if parts.len() < self.manifest.parts().len() {
            let before = super::installed(txn, space, &self.app)?;
            let before = before.map_or_else(Vec::new, |manifest| manifest.parts().to_vec());
            let whole = whole(txn, &before)?;
            return Ok(Weighed::Lacking(Lacked::of(
                self.manifest.parts(),
                &before,
                |part| kept.contains(&part),
                |part| whole.get(&part).copied(),
            )));
        }
        Ok(match admit(&self.manifest, parts, sizes) {
            Ok(formats) => Weighed::Fit(fresh, formats),
            Err(unadmitted) => Weighed::Unadmitted(unadmitted),
        })
    }

    /// Records in `txn` that the app of `space` has this version, whose parts
    /// [`keep_part`] kept and whose data knows `formats`, by `act`, and is there
    /// from then on for what `tenure` says: whether it does.
    ///
    /// # Errors
    ///
    /// As [`record_version`](super::record_version).
    pub(crate) fn record(
        &self,
        txn: &mut impl Transaction,
        space: Space,
        (tenure, formats): (Tenure, &Formats),
        act: &Act,
    ) -> Result<Installing> {
        let id = space.id();
        if !stand_ins::hold(txn, id, &self.app, (tenure, act.at()))? {
            return Ok(Installing::Lent(space));
        }
        data::know(txn, self.body(), formats);
        let version = (&self.manifest, self.debut);
        let turned = super::record_version(txn, (id, &self.app), version, act)?;
        Ok(turned.of(space))
    }

    /// Appends `bytes(app) | debut u8 | manifest | count u32 | bytes(part)*`.
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.app.as_str().as_bytes())?;
        self.debut.encode(out);
        self.manifest.encode(out).map_err(io::Error::other)?;
        let count = u32::try_from(self.parts.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for part in &self.parts {
            put_bytes(out, part.bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Consignment::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let app = super::spelled(reader.bytes()?)?;
        let debut = Debut::decode(reader)?;
        let manifest = Manifest::decode(reader)?;
        let mut parts = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            parts.push(Packed::kept(reader.bytes()?));
        }
        Ok(Self {
            app,
            debut,
            manifest,
            parts,
        })
    }
}

/// What a consignment comes to in a space, by the records.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Weighed {
    /// These parts are neither sent nor recorded, or were sent with too few
    /// others: none of them is recorded.
    Lacking(Vec<Lacked>),
    /// The parts make no body that may be installed there.
    Unadmitted(Unadmitted),
    /// They do, whose data knows these formats. These are not recorded yet.
    Fit(BTreeMap<Digest, Packed>, Formats),
}

/// The formats of the data of the body that `manifest` and `parts` make, or why
/// it is none of an app in a space whose sizes are `sizes`.
fn admit(
    manifest: &Manifest,
    parts: Vec<Backed>,
    sizes: &Sizes,
) -> std::result::Result<Formats, Unadmitted> {
    let body = manifest.make(parts, sizes).map_err(|unmade| match unmade {
        Unmade::Large(exceeds) => Unadmitted::Exceeds(exceeds),
        other @ (Unmade::Other(_) | _) => Unadmitted::Unfit(other.to_string()),
    })?;
    match oleaph_storage::admit(Language::Wasm, &body, sizes) {
        // A process that reads no Wasm measures only the body: the shards,
        // which do, refuse to run what is no app.
        Err(Unadmitted::Uninterpreted) => return Ok(Formats::default()),
        admitted => admitted?,
    }
    let read = Body::new(manifest.body(), &body, Allowance::DEFAULT);
    oleaph_storage::formats(Language::Wasm, read).map_err(|unread| match unread {
        Uncatalogued::Uninterpreted => Unadmitted::Uninterpreted,
        other @ (Uncatalogued::Unread(_) | _) => Unadmitted::Unfit(other.to_string()),
    })
}

/// A body as the meta shard records it: read quickly, and put together
/// apart from whoever holds the state.
#[derive(Debug)]
pub struct Module {
    manifest: Manifest,
    parts: Vec<Backed>,
}

impl Module {
    /// The body, or `None` when the records make another than they say.
    #[must_use]
    pub fn body(self) -> Option<Vec<u8>> {
        self.manifest.make(self.parts, &Sizes::MOST).ok()
    }
}

/// The body of the version of `digest`, from the meta shard's state `kv`,
/// once an app was of it.
///
/// # Errors
///
/// When the medium fails.
pub fn module<M: Medium>(
    kv: &KvStateOn<M>,
    digest: Digest,
) -> std::result::Result<Option<Module>, M::Error> {
    let Some(record) = kv.get(&module_key(digest))? else {
        return Ok(None);
    };
    let Ok(manifest) = Manifest::decode(&mut Reader::new(&record)) else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    for part in manifest.parts() {
        let find = |named| Ok(kv.get(&part_key(named))?.map(|kept| Packed::kept(&kept)));
        let Some(packed) = find(*part)? else {
            return Ok(None);
        };
        let Some(backed) = Backed::found(packed, find)? else {
            return Ok(None);
        };
        parts.push(backed);
    }
    Ok(Some(Module { manifest, parts }))
}

/// What records the body of `digest` elsewhere as the meta shard's state `kv`
/// does, if it does.
///
/// # Errors
///
/// When the medium fails.
pub fn carried<M: Medium>(
    kv: &KvStateOn<M>,
    digest: Digest,
) -> std::result::Result<Option<WriteBatch>, M::Error> {
    let Some(record) = kv.get(&module_key(digest))? else {
        return Ok(None);
    };
    let Ok(manifest) = Manifest::decode(&mut Reader::new(&record)) else {
        return Ok(None);
    };
    let mut batch = WriteBatch::new().put(module_key(digest), record.into_owned());
    let mut parts = manifest.parts().to_vec();
    while let Some(named) = parts.pop() {
        let Some(part) = kv.get(&part_key(named))? else {
            return Ok(None);
        };
        let part = Packed::kept(&part);
        batch = batch.put(part_key(named), part.bytes());
        if let Some(base) = part.base() {
            batch = batch.put(over_key(base, named), []);
            parts.push(base);
        }
    }
    Ok(Some(batch))
}

/// The part of `digest`, packed as `txn` reads it recorded.
///
/// # Errors
///
/// When the medium fails.
pub(crate) fn part(txn: &mut impl Transaction, digest: Digest) -> Result<Option<Packed>> {
    let kept = txn.get(&part_key(digest))?;
    Ok(kept.map(|part| Packed::kept(&part)))
}

/// `packed`, with what it is packed over, if `txn` reads that recorded.
fn backed(txn: &mut impl Transaction, packed: Packed) -> Result<Option<Backed>> {
    Backed::found(packed, |base| part(txn, base))
}

/// Which part each of `parts` lies whole in, as `txn` reads them recorded:
/// itself, or the one it is packed over.
fn whole(txn: &mut impl Transaction, parts: &[Digest]) -> Result<BTreeMap<Digest, Digest>> {
    let mut whole = BTreeMap::new();
    for digest in parts {
        if let Some(part) = part(txn, *digest)? {
            let _twice = whole.insert(*digest, part.base().unwrap_or(*digest));
        }
    }
    Ok(whole)
}

/// What the body of `digest` is made of, as `txn` reads it recorded.
///
/// # Errors
///
/// When the medium fails.
pub(crate) fn manifest(txn: &mut impl Transaction, digest: Digest) -> Result<Option<Manifest>> {
    let record = txn.get(&module_key(digest))?;
    Ok(record.and_then(|record| Manifest::decode(&mut Reader::new(&record)).ok()))
}

/// Keeps `part`, of `digest`, in `txn`, if it is not kept yet. Each goes in
/// a transaction of its own, before [`record`] names them all: a body whole
/// may be more than one command holds.
pub(crate) fn keep_part(txn: &mut impl Transaction, digest: Digest, part: &Packed) -> Result<()> {
    let key = part_key(digest);
    if txn.get(&key)?.is_none() {
        txn.put(key, part.bytes().to_vec());
        if let Some(base) = part.base() {
            txn.put(over_key(base, digest), []);
        }
    }
    Ok(())
}

/// Records in `txn` what the body of `manifest` is made of.
///
/// # Errors
///
/// When its parts are more than a record counts.
pub(crate) fn record(txn: &mut impl Transaction, manifest: &Manifest) -> Result<()> {
    let mut record = Vec::new();
    manifest.encode(&mut record).map_err(io::Error::other)?;
    txn.put(module_key(manifest.body()), record);
    Ok(())
}

/// Deletes the bodies `gone`, and each part of theirs unless a body left is
/// of it or a part left is packed over it.
fn delete(txn: &mut impl Transaction, gone: &BTreeSet<Digest>) -> Result<()> {
    let mut needed = BTreeSet::new();
    let mut parts = Vec::new();
    for (_, record) in txn.range(Bound::Included(MODULES), Bound::Excluded(MODULES_END))? {
        let manifest = Manifest::decode(&mut Reader::new(&record))?;
        if gone.contains(&manifest.body()) {
            parts.extend_from_slice(manifest.parts());
        } else {
            needed.extend(manifest.parts().iter().copied());
        }
    }
    for body in gone {
        txn.delete(module_key(*body));
        data::unknow(txn, *body);
    }
    while let Some(named) = parts.pop() {
        if needed.contains(&named) || is_under(txn, named)? {
            continue;
        }
        let Some(part) = part(txn, named)? else {
            continue;
        };
        txn.delete(part_key(named));
        // Its base may have been there for it alone.
        if let Some(base) = part.base() {
            txn.delete(over_key(base, named));
            parts.push(base);
        }
    }
    Ok(())
}

/// Whether a part is packed over that of `digest`.
fn is_under(txn: &mut impl Transaction, digest: Digest) -> Result<bool> {
    let first = [OVER, digest.bytes()].concat();
    let last = End::past_prefix(&first);
    let over = txn.range(Bound::Included(&first), last.bound())?;
    Ok(!over.is_empty())
}

/// The key of the record that the part of `digest` is packed over that of
/// `base`.
fn over_key(base: Digest, digest: Digest) -> Vec<u8> {
    [OVER, base.bytes(), digest.bytes()].concat()
}

/// The key of the body of the version of `digest`.
fn module_key(digest: Digest) -> Vec<u8> {
    [MODULES, digest.bytes()].concat()
}

/// The key of the part of `digest`.
fn part_key(digest: Digest) -> Vec<u8> {
    [PARTS, digest.bytes()].concat()
}

#[cfg(test)]
pub(crate) mod tests;
