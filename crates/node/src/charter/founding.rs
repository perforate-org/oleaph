//! What a chartered shard starts from: nothing, or another shard's state as
//! of a moment, which a `restored` line of its [charter](oleaph_charter)
//! names by its hash.
//!
//! The state lies in the file `<hash>.restored` beside the charter, where
//! [`keep`] puts it.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_bft::{ChunkHash, Ledger, Parted, Vouchers};
use oleaph_charter::{Charter, Keeps};
use oleaph_consensus::NodeId;
use oleaph_meta::NamespaceName;
use oleaph_meta::global::{Listings, Registry};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::KvState;

/// Why a shard does not start from the state its charter names.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfounded {
    /// The state cannot be read.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The state is not beside the charter.
    #[error("no {}: `oleaph rewind` writes it", .0.display())]
    Missing(PathBuf),
    /// The file named as the state holds another, or none.
    #[error("{} is not the state it is named after", .0.display())]
    Other(PathBuf),
    /// The shard has the id of the one whose state it starts from.
    #[error("{0} is the shard it is restored from: give it an id of its own")]
    SameShard(ShardId),
}

/// The state the shard of `charter` starts from, when that is another's: it
/// lies beside the charter, which is at `path`.
///
/// # Errors
///
/// [`Unfounded`].
pub fn state(charter: &Charter, path: &Path) -> Result<Option<Parted>, Unfounded> {
    let Some(hash) = charter.restored() else {
        return Ok(None);
    };
    let file = path.with_file_name(name(hash));
    let bytes = match std::fs::read(&file) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(Unfounded::Missing(file));
        }
        read => read?,
    };
    if ChunkHash::of(&bytes) != hash {
        return Err(Unfounded::Other(file));
    }
    let Ok(parted) = Parted::decode(&bytes) else {
        return Err(Unfounded::Other(file));
    };
    if parted.shard() == charter.shard() {
        return Err(Unfounded::SameShard(charter.shard()));
    }
    let renamed = parted.renamed(whole(charter), charter.terms());
    renamed.ok_or(Unfounded::Other(file)).map(Some)
}

/// The state `node` starts the shard of `charter` from, as [`state`] says.
/// One of a later committee may be without the file: the members of the
/// first hand it the state.
///
/// # Errors
///
/// As [`state`].
pub fn state_of(charter: &Charter, path: &Path, node: NodeId) -> Result<Option<Parted>, Unfounded> {
    match state(charter, path) {
        Err(Unfounded::Missing(_)) if charter.first().committee().key(node).is_none() => Ok(None),
        founding => founding,
    }
}

/// Puts `parted` in the folder `to`, for a charter there to name: its hash,
/// and the file.
///
/// # Errors
///
/// When it cannot be written.
pub fn keep(parted: &Parted, to: &Path) -> io::Result<(ChunkHash, PathBuf)> {
    let mut bytes = Vec::new();
    parted.encode(&mut bytes)?;
    let hash = ChunkHash::of(&bytes);
    let file = to.join(name(hash));
    std::fs::create_dir_all(to)?;
    std::fs::write(&file, &bytes)?;
    Ok((hash, file))
}

/// The name of the file of the state `hash` names.
fn name(hash: ChunkHash) -> String {
    format!("{hash}.restored")
}

/// Who decides the first epoch of the shard of `charter`.
#[must_use]
pub fn vouchers(charter: &Charter) -> Vouchers {
    Vouchers::first(charter.shard(), charter.first())
}

/// The shard of `charter` as it starts, holding every key of its namespace.
fn whole(charter: &Charter) -> Shard {
    let namespace = charter.namespace().map(|(id, _)| *id);
    Shard::whole(namespace.unwrap_or(NamespaceId::DEFAULT), charter.shard())
}

/// The ledger of the shard of `charter` before its first height, from
/// `founding`, the state it starts from if that is another's
/// ([`state`]).
///
/// # Errors
///
/// When a key of that state cannot be read.
pub fn ledger(charter: &Charter, founding: Option<Parted>) -> io::Result<Ledger> {
    let ledger = match (founding, charter.restored()) {
        (Some(founding), _) => Ledger::born(founding)?,
        (None, Some(_)) => Ledger::awaiting(charter.shard()),
        (None, None) => {
            let state = ShardState::new(whole(charter), KvState::default());
            Ledger::new(state).on(charter.terms())
        }
    };
    let ledger = ledger
        .writers(charter.writers().clone())
        .trust(charter.trust().clone());
    let ledger = named(ledger, charter.namespace().map(|(_, name)| name));
    Ok(match charter.keeps() {
        Keeps::Registry => {
            let registry = Registry::new(charter.shard(), charter.first());
            ledger.ruled(Arc::new(registry))
        }
        Keeps::Data | _ => ledger.listed(Arc::new(Listings::new())),
    })
}

/// `ledger`, of the namespace called `name` if the charter names one, which
/// the requests its apps' callers sign have to be to.
#[must_use]
pub(crate) fn named(ledger: Ledger, name: Option<&NamespaceName>) -> Ledger {
    match name {
        Some(name) => ledger.named(name.as_str()),
        None => ledger,
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::ChunkHash;
    use oleaph_charter::Charter;
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_shard::{NamespaceId, Shard, ShardId};

    use super::{Unfounded, keep, ledger, state, state_of};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Consensus);
        format!("member {id} 127.0.0.1:700{id} {transport} {consensus} {operator}")
    }

    #[test]
    fn a_charter_may_start_from_another_shard_s_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("charter");
        let controller = Principal::of(&secret(3).public_key(KeyPurpose::Caller));
        let on = |shard: u64, hash: ChunkHash| {
            let named = format!("shard {shard}\nnamespace 8 again\nrestored {hash}");
            let lines = format!("{named}\ncontroller {controller}");
            Charter::parse(&format!("{lines}\n{}", member(1, "alice"))).unwrap()
        };
        let old = Charter::parse(&format!("shard 40\n{}", member(1, "alice"))).unwrap();
        assert_eq!(state(&old, &path).unwrap(), None, "from nothing");
        let parted = ledger(&old, None).unwrap().again().unwrap().unwrap();
        let (hash, kept) = keep(&parted, dir.path()).unwrap();

        let new = on(41, hash);
        let founding = state(&new, &path).unwrap().unwrap();
        let ledger = ledger(&new, Some(founding)).unwrap();
        assert_eq!(
            ledger.shard(),
            &Shard::whole(NamespaceId::new(8), ShardId::new(41))
        );
        assert!(ledger.terms().controls(controller), "as the charter says");

        let why = |charter: &Charter| state(charter, &path).unwrap_err().to_string();
        let same = why(&on(40, hash));
        assert!(same.contains("an id of its own"), "{same}");
        let missing = why(&on(41, ChunkHash::of(b"other")));
        assert!(missing.contains("`oleaph rewind` writes it"), "{missing}");
        let elsewhere = on(41, ChunkHash::of(b"other"));
        let member = state_of(&elsewhere, &path, NodeId::new(1));
        assert!(matches!(member, Err(Unfounded::Missing(_))), "{member:?}");
        let later = state_of(&elsewhere, &path, NodeId::new(2)).unwrap();
        assert_eq!(later, None, "the others hand it over");
        let folder = ChunkHash::of(b"folder");
        std::fs::create_dir_all(kept.with_file_name(format!("{folder}.restored"))).unwrap();
        let folder = state(&on(41, folder), &path);
        assert!(matches!(folder, Err(Unfounded::Io(_))), "{folder:?}");
        let other = ChunkHash::of(b"garbage");
        let named = kept.with_file_name(format!("{other}.restored"));
        std::fs::write(named, "garbage").unwrap();
        let garbage = why(&on(41, other));
        assert!(garbage.contains("is not the state"), "{garbage}");
        std::fs::write(kept, "changed").unwrap();
        let changed = why(&on(41, hash));
        assert!(changed.contains("is not the state"), "{changed}");
    }
}
