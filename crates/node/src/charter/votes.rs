//! The keys a node votes with, and those it is known by for good.
//!
//! A node votes in each epoch of each shard with a key of its own, which
//! is gone once the epoch is ([`Keyring`]). They are drawn at random and
//! kept in `votes`, in the node's directory: a file for each shard, named
//! by its id, with one beside it for each shard its splits make, and
//! `standby`, the key the node votes with where a committee seats it in a
//! member's place, which it pledges to the registry beforehand. No backup
//! holds them, and none should: whoever has a key of an epoch that ended
//! may help to forge what its committee decided.
//!
//! The node's secret derives the others: the key it is enrolled under,
//! which signs which keys it votes with, and the caller's.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::args::seating::Seating;
use oleaph_bft::Domain;
use oleaph_bft::dag::Keyring;
use oleaph_crypto::{KeyPurpose, NodeSecret, ResistantKey, Signature, SigningKey, VerifyingKey};
use oleaph_meta::global::{Pledge, PledgeCertificate};
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

/// Where a node keeps the keys it votes with, in its directory.
const VOTES: &str = "votes";

/// The keys a node votes with, on its disk.
#[derive(Debug, Clone)]
pub struct Votes {
    dir: PathBuf,
}

impl Votes {
    /// The keys of the node whose directory is `node`.
    #[must_use]
    pub fn new(node: &Path) -> Self {
        Self {
            dir: node.join(VOTES),
        }
    }

    /// The keys the node votes with in `shard`. A key it drew for the
    /// shard before the shard had an id, as one a split was to make, or as
    /// one that would seat it, moves there once a committee knows it by
    /// it.
    ///
    /// # Errors
    ///
    /// When the files cannot be read or written, or a replica of the shard
    /// has them open.
    pub fn of(&self, shard: ShardId) -> io::Result<Keyring> {
        let ring = self.ring(&shard.get().to_string())?;
        Ok(ring.sparing(self.spares()?))
    }

    /// The key the node votes with in `seating`, drawn if it has none yet:
    /// the same until it is seated.
    ///
    /// # Errors
    ///
    /// As [`Votes::of`].
    pub fn next(&self, seating: Seating) -> io::Result<ResistantKey> {
        let mut ring = match seating {
            Seating::Charter(shard) => self.of(shard)?,
            Seating::Standby => self.ring(Seating::STANDBY)?,
        };
        let key = ring.upcoming()?.verifying_key();
        ResistantKey::new(key).map_err(io::Error::other)
    }

    /// Forgets the keys the node voted with in `shard`, for good, and those it
    /// drew for the shards that were to come of it. No replica of it is to
    /// run.
    ///
    /// # Errors
    ///
    /// When the files cannot be removed.
    pub fn forget(&self, shard: ShardId) -> io::Result<()> {
        let name = shard.get().to_string();
        let own = self.dir.join(&name);
        let of_it = |path: &PathBuf| path.file_stem().is_some_and(|stem| *stem == *name);
        let drawn = match self.spares() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            drawn => drawn?,
        };
        let files = drawn.into_iter().filter(of_it).chain([own]);
        for file in files {
            match fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                Ok(()) | Err(_) => {}
            }
        }
        Ok(())
    }

    /// The keys in the file `name`.
    fn ring(&self, name: &str) -> io::Result<Keyring> {
        Keyring::open(&self.dir.join(name), |bytes| {
            getrandom::fill(bytes).map_err(io::Error::other)
        })
    }

    /// The files that may hold a key drawn for a shard before it had an
    /// id: the standby key's, and those beside each shard's. A ring was
    /// opened before, which makes the directory.
    fn spares(&self) -> io::Result<Vec<PathBuf>> {
        let mut spares = vec![self.dir.join(Seating::STANDBY)];
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            // A shard's own file has no extension.
            if path.extension().is_some() {
                spares.push(path);
            }
        }
        Ok(spares)
    }
}

/// Who a node is to the shards it holds: its id, the key it is enrolled
/// under, the caller it writes as, and the keys it votes with.
#[derive(Debug, Clone)]
pub struct Credentials {
    node: NodeId,
    transport: ResistantKey,
    enrolment: SigningKey,
    caller: SigningKey,
    votes: Votes,
}

impl Credentials {
    /// Node `node`, whose secret is `secret` and whose directory is `dir`.
    #[must_use]
    pub fn new(node: NodeId, secret: &NodeSecret, dir: &Path) -> Self {
        Self {
            node,
            transport: secret.transport_key(),
            enrolment: secret.signing_key(KeyPurpose::Enrolment),
            caller: secret.signing_key(KeyPurpose::Caller),
            votes: Votes::new(dir),
        }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// The key the others reach it by.
    #[must_use]
    pub const fn transport(&self) -> &ResistantKey {
        &self.transport
    }

    /// The caller it writes to a shard as.
    #[must_use]
    pub const fn caller(&self) -> &SigningKey {
        &self.caller
    }

    /// The keys it votes with.
    #[must_use]
    pub const fn votes(&self) -> &Votes {
        &self.votes
    }

    /// The key it is enrolled under.
    #[must_use]
    pub fn enrolment(&self) -> VerifyingKey {
        self.enrolment.verifying_key()
    }

    /// Its signature on `statement`, by the key it is enrolled under.
    #[must_use]
    pub fn sign(&self, statement: &[u8]) -> Signature {
        self.enrolment.sign(statement)
    }

    /// `pledge`, signed in `domain`, the registry's.
    #[must_use]
    pub fn certify(&self, pledge: Pledge, domain: Domain) -> PledgeCertificate {
        let signature = self.sign(&pledge.statement(domain));
        PledgeCertificate::new(pledge, signature)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Epoch;
    use oleaph_shard::{Epoch as SpanEpoch, ShardId};

    use super::{Seating, Votes};

    #[test]
    fn a_key_is_the_same_until_the_node_is_seated() {
        let dir = tempfile::tempdir().unwrap();
        let votes = Votes::new(dir.path());
        let shard = ShardId::new(40);
        for seating in [Seating::Standby, Seating::Charter(shard)] {
            let key = votes.next(seating).unwrap();
            assert_eq!(votes.next(seating).unwrap(), key, "{seating:?}");
            let mut ring = votes.of(shard).unwrap();
            assert!(ring.fits(Epoch::FIRST, key.key()).unwrap(), "{seating:?}");
            let seated = ring.enter(Epoch::FIRST, Some(key.key())).unwrap();
            assert_eq!(
                seated.map(|seat| seat.verifying_key()),
                Some(key.key().clone())
            );
            drop(ring);
            assert_ne!(votes.next(seating).unwrap(), key, "another: {seating:?}");
        }
    }

    #[test]
    fn the_keys_of_a_shard_are_forgotten_with_those_drawn_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let votes = Votes::new(dir.path());
        let gone = ShardId::new(40);
        votes.forget(gone).unwrap();
        let mut heirs = Vec::new();
        for shard in [gone, ShardId::new(41), ShardId::new(4)] {
            let mut ring = votes.of(shard).unwrap();
            let heir = ring.heir(SpanEpoch::new(3)).unwrap().verifying_key();
            drop(ring);
            let own = votes.next(Seating::Charter(shard)).unwrap();
            heirs.push((shard, heir, own));
        }
        votes.forget(gone).unwrap();
        votes.forget(gone).unwrap();
        let mut left = Vec::new();
        for (shard, heir, own) in heirs {
            let is_own = votes.next(Seating::Charter(shard)).unwrap() == own;
            let mut child = votes.of(ShardId::new(50)).unwrap();
            let seated = child.enter(Epoch::FIRST, Some(&heir)).unwrap();
            left.push((shard.get(), is_own, seated.is_some()));
        }
        assert_eq!(
            left,
            [(40, false, false), (41, true, true), (4, true, true)]
        );
        std::fs::create_dir_all(dir.path().join("votes/42")).unwrap();
        assert!(votes.forget(ShardId::new(42)).is_err(), "no file");
    }

    #[test]
    fn a_shard_a_split_made_takes_the_key_drawn_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let votes = Votes::new(dir.path());
        let mut parent = votes.of(ShardId::new(40)).unwrap();
        let heir = parent.heir(SpanEpoch::new(3)).unwrap().verifying_key();
        let mut child = votes.of(ShardId::new(41)).unwrap();
        assert!(child.enter(Epoch::FIRST, Some(&heir)).unwrap().is_some());
        drop(child);
        let mut other = votes.of(ShardId::new(42)).unwrap();
        assert_eq!(other.enter(Epoch::FIRST, Some(&heir)).unwrap(), None);
    }
}
