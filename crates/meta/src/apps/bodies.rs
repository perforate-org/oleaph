//! The bodies of the apps of crash fault tolerant namespaces, as the meta
//! shard records them:
//!
//! ```text
//! module/<digest [u8; 32]> the manifest of the body, kept once recorded
//! part/<digest [u8; 32]>  a part of a body, packed
//! ```
//!
//! A body lies here in the parts its [`Manifest`] names, so what apps have
//! in common, such as the engine of their language, is kept once. Whoever
//! installs one sends only the parts the records lack: it names them all
//! first, and the meta shard's leader answers with those it is to send.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::NamespaceId;
use oleaph_storage::{
    AppName, Debut, Digest, Install, KvStateOn, Language, Manifest, Medium, Packed, Sizes,
    Unadmitted, Unmade,
};

use super::Installing;
use crate::{MetaError, Result};

/// What the key of the body of a version begins with.
const MODULES: &[u8] = b"module/";
/// What the key of a part of a body begins with.
const PARTS: &[u8] = b"part/";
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
    /// first what it is made of, then the parts that are lacking.
    ///
    /// # Errors
    ///
    /// Those of `send`, and [`MetaError::Contended`] when parts were lacking
    /// to the last.
    pub(crate) async fn send<F>(
        (app, body, debut): (&AppName, &[u8], Debut),
        mut send: impl FnMut(Self) -> F,
    ) -> Result<Installing>
    where
        F: Future<Output = Result<Installing>>,
    {
        let (manifest, parts) = Manifest::of(body);
        let mut lacking = BTreeSet::new();
        for _ in 0..SENDS {
            let picked = manifest.pick(&parts, &lacking);
            let picked: Vec<&[u8]> = picked.into_iter().map(|(_, part)| part).collect();
            let answer = send(Self {
                app: app.clone(),
                debut,
                manifest: manifest.clone(),
                parts: Packed::each(&picked),
            });
            match answer.await? {
                Installing::Lacking(digests) => lacking = digests.into_iter().collect(),
                ended @ (Installing::Installed(_) | _) => return Ok(ended),
            }
        }
        Err(MetaError::Contended)
    }

    /// What it comes to in a namespace whose sizes are `sizes`, by the records
    /// `txn` reads.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub(crate) fn weigh(&self, txn: &mut impl Transaction, sizes: &Sizes) -> Result<Weighed> {
        let mut sent = BTreeMap::new();
        for part in &self.parts {
            // One that is none is of no manifest, so it is lacking still.
            if let Ok(unpacked) = part.unpack() {
                let _twice = sent.insert(Digest::component(&unpacked), part.clone());
            }
        }
        let mut parts = Vec::new();
        let mut fresh = BTreeMap::new();
        let mut unkept = BTreeSet::new();
        for digest in self.manifest.parts() {
            if let Some(kept) = txn.get(&part_key(*digest))? {
                parts.push(Packed::kept(&kept));
                continue;
            }
            let _unkept = unkept.insert(*digest);
            if let Some(part) = sent.get(digest) {
                parts.push(part.clone());
                let _twice = fresh.insert(*digest, part.clone());
            }
        }
        if fresh.len() < unkept.len() {
            return Ok(Weighed::Lacking(unkept.into_iter().collect()));
        }
        Ok(match admit(&self.manifest, parts, sizes) {
            Ok(()) => Weighed::Fit(fresh),
            Err(unadmitted) => Weighed::Unadmitted(unadmitted),
        })
    }

    /// Records in `txn` that the app of `namespace` has this version, whose
    /// parts [`keep_part`] kept: whether it does.
    ///
    /// # Errors
    ///
    /// As [`record_version`](super::record_version).
    pub(crate) fn record(
        &self,
        txn: &mut impl Transaction,
        namespace: NamespaceId,
    ) -> Result<bool> {
        super::record_version(txn, (namespace, &self.app), &self.manifest, self.debut)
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

/// What a consignment comes to in a namespace, by the records.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Weighed {
    /// These parts are neither sent nor recorded, or were sent with too few
    /// others: none of them is recorded.
    Lacking(Vec<Digest>),
    /// The parts make no body that may be installed there.
    Unadmitted(Unadmitted),
    /// They do. These are not recorded yet.
    Fit(BTreeMap<Digest, Packed>),
}

/// Why `manifest` and `parts` make no body of an app in a namespace whose
/// sizes are `sizes`.
fn admit(
    manifest: &Manifest,
    parts: Vec<Packed>,
    sizes: &Sizes,
) -> std::result::Result<(), Unadmitted> {
    let body = manifest.make(parts, sizes).map_err(|unmade| match unmade {
        Unmade::Large(exceeds) => Unadmitted::Exceeds(exceeds),
        other @ (Unmade::Other(_) | _) => Unadmitted::Unfit(other.to_string()),
    })?;
    match oleaph_storage::admit(Language::Wasm, &body, sizes) {
        // A process that reads no Wasm measures only the body: the shards,
        // which do, refuse to run what is no app.
        Err(Unadmitted::Uninterpreted) => Ok(()),
        admitted => admitted,
    }
}

/// A body as the meta shard records it: read quickly, and put together
/// apart from whoever holds the state.
#[derive(Debug)]
pub struct Module {
    manifest: Manifest,
    parts: Vec<Packed>,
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
        let Some(part) = kv.get(&part_key(*part))? else {
            return Ok(None);
        };
        parts.push(Packed::kept(&part));
    }
    Ok(Some(Module { manifest, parts }))
}

/// Keeps `part`, of `digest`, in `txn`, if it is not kept yet. Each goes in
/// a transaction of its own, before [`record`] names them all: a body whole
/// may be more than one command holds.
pub(crate) fn keep_part(txn: &mut impl Transaction, digest: Digest, part: &Packed) -> Result<()> {
    let key = part_key(digest);
    if txn.get(&key)?.is_none() {
        txn.put(key, part.bytes().to_vec());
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
