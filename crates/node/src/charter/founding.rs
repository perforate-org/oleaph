//! What a chartered shard starts from: nothing, or another shard's state as
//! of a moment, which a `restored` line of its [charter](oleaph_charter)
//! names by its hash.
//!
//! The state lies in the file `<hash>.restored` beside the charter, where
//! [`keep`] puts it, and the chunks of the large objects it names in the
//! folder `<hash>.chunks`, where [`stash`] puts those an archive holds. A
//! member that lacks one gets it from another as it is read.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_bft::{ChunkHash, Ledger, Parted, Vouchers};
use oleaph_charter::{Charter, Keeps};
use oleaph_client::{Chunk, ChunkName};
use oleaph_consensus::NodeId;
use oleaph_meta::NamespaceName;
use oleaph_meta::global::{Listings, Registry};
use oleaph_objects::Depot;
use oleaph_raft::Held;
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::KvState;

use crate::bodies::{CHUNKS, Source, Uncarried, carried};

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
    /// The bodies of its large objects cannot be taken over.
    #[error("the large objects: {0}")]
    Bodies(#[from] Uncarried),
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

/// Puts the chunks of the large objects that `parted` names, those `held` has
/// of `namespace`, beside `file`, which holds it: how many are missing there
/// still. What another archive gave before counts.
///
/// # Errors
///
/// When the objects or a chunk cannot be read, or one not kept.
pub async fn stash(
    parted: &Parted,
    (held, namespace): (&Held, NamespaceId),
    file: &Path,
) -> Result<usize, Uncarried> {
    let stashed = Stash(Depot::open(file.with_extension(CHUNKS))?);
    let source = Topped {
        stashed: &stashed,
        held,
    };
    let states = (namespace, vec![parted.kv()]);
    carried(states, &source, (STASHED, &stashed.0)).await
}

/// Puts the chunks that lie beside the charter at `path` for `parted`, which
/// its shard starts from, in `depot`, the node's: how many are missing.
///
/// # Errors
///
/// As [`stash`].
pub async fn unstash(
    parted: &Parted,
    charter: &Charter,
    path: &Path,
    depot: &Depot,
) -> Result<usize, Uncarried> {
    let Some(hash) = charter.restored() else {
        return Ok(0);
    };
    let stashed = Stash(Depot::open(
        path.with_file_name(name(hash)).with_extension(CHUNKS),
    )?);
    let namespace = whole(charter).namespace();
    let states = (namespace, vec![parted.kv()]);
    carried(states, &stashed, (namespace, depot)).await
}

/// The chunks beside a charter, whatever their namespace is named.
#[derive(Debug)]
struct Stash(Depot);

impl Source for Stash {
    async fn chunk(
        &self,
        _namespace: NamespaceId,
        _at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        Ok(self.0.chunk(STASHED, name)?)
    }
}

/// The chunks beside a charter, and an archive's for those not there.
#[derive(Debug)]
struct Topped<'a> {
    stashed: &'a Stash,
    held: &'a Held,
}

impl Source for Topped<'_> {
    async fn chunk(
        &self,
        namespace: NamespaceId,
        at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        match self.stashed.chunk(namespace, at, name).await? {
            None => Source::chunk(self.held, namespace, at, name).await,
            there => Ok(there),
        }
    }
}

/// What to say when `missing` chunks were not there for `shard` to start with,
/// if any.
#[must_use]
pub fn without(shard: ShardId, missing: usize) -> Option<String> {
    (missing > 0).then(|| {
        format!(
            "{shard} starts without {missing} chunks of large objects, which are not beside its charter"
        )
    })
}

/// The namespace the chunks beside a charter lie under: they are all of one,
/// which the charter names anew.
const STASHED: NamespaceId = NamespaceId::DEFAULT;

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
    let ledger = governed(ledger, charter);
    Ok(match charter.keeps() {
        Keeps::Registry => {
            let registry = Registry::new(charter.shard(), charter.first());
            ledger.ruled(Arc::new(registry))
        }
        keeps @ (Keeps::Data | Keeps::Shared(_) | Keeps::Directory(_) | _) => {
            following(ledger, keeps)
        }
    })
}

/// `ledger`, of a shard that keeps what `keeps` says, which is not the
/// registry: it follows that, or a directory of namespaces.
pub(crate) fn following(ledger: Ledger, keeps: &Keeps) -> Ledger {
    let ledger = ledger.listed(Arc::new(Listings::new()));
    match keeps {
        Keeps::Shared(rules) => ledger.ruled(Arc::new(*rules)),
        Keeps::Directory(tenants) => ledger.ruled(Arc::new(tenants.clone())),
        Keeps::Data | Keeps::Registry | _ => ledger,
    }
}

/// The ledger of the shard `shard` before its first height, which came of the
/// shard of `charter`.
///
/// A split made it, or it was founded beside that. It starts from `born`, what
/// that handed it, or takes a state its shard kept.
///
/// # Errors
///
/// As [`ledger`].
pub fn descendant(charter: &Charter, shard: ShardId, born: Option<Parted>) -> io::Result<Ledger> {
    let ledger = match born {
        Some(born) => Ledger::born(born)?,
        None => Ledger::awaiting(shard),
    };
    Ok(following(governed(ledger, charter), charter.keeps()))
}

/// `ledger`, which those write whom `charter` lets, and so on, as it does for
/// every shard of its namespace.
fn governed(ledger: Ledger, charter: &Charter) -> Ledger {
    let ledger = ledger
        .writers(charter.writers().clone())
        .trust(charter.trust().clone());
    named(ledger, charter.namespace().map(|(_, name)| name))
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
    use oleaph_bft::{ChunkHash, Parted, Terms};
    use oleaph_charter::Charter;
    use oleaph_client::Chunk;
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_objects::Depot;
    use oleaph_raft::{Archive, Held};
    use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};

    use super::{Unfounded, keep, ledger, stash, state, state_of, unstash, without};
    use crate::bodies::shelf::Shelf;

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Enrolment);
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
        let parted = oleaph_bft::reunite([ledger(&old, None).unwrap()]).unwrap();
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

    #[test]
    fn a_shard_tells_of_the_chunks_it_starts_without() {
        assert_eq!(without(ShardId::new(41), 0), None);
        let told = without(ShardId::new(41), 1).unwrap();
        assert!(told.starts_with("s41 starts without 1 chunks"), "{told}");
    }

    #[tokio::test]
    async fn the_large_objects_of_a_state_lie_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::default();
        let (one, other) = (shelf.stock(1).await, shelf.stock(2).await);
        let ledger = NamespaceId::new(7);
        let old = Shard::whole(ledger, ShardId::new(40));
        let kept = ShardState::new(old, shelf.state()).into_medium();
        let parted = Parted::new(kept, Terms::first());
        let archived = |name: &str, chunk: &Chunk| {
            let held = Held::of(Archive::new(dir.path().join(name)));
            held.put(ledger, chunk.as_bytes()).unwrap();
            held
        };
        let (hash, file) = keep(&parted, dir.path()).unwrap();
        let first = archived("first", &one);
        let missing = stash(&parted, (&first, ledger), &file).await.unwrap();
        assert_eq!(missing, 1, "the other");

        let path = dir.path().join("charter");
        let head = format!("shard 41\nnamespace 8 again\nrestored {hash}");
        let charter = Charter::parse(&format!("{head}\n{}", member(1, "alice"))).unwrap();
        let founding = state(&charter, &path).unwrap().unwrap();
        let depot = Depot::open(dir.path().join("node")).unwrap();
        let planted = || unstash(&founding, &charter, &path, &depot);
        assert_eq!(planted().await.unwrap(), 1, "not there either");

        let second = archived("second", &other);
        let left = stash(&parted, (&second, ledger), &file).await.unwrap();
        assert_eq!(left, 0, "another member's archive had it");
        assert_eq!(planted().await.unwrap(), 0);
        for chunk in [one, other] {
            let there = depot.chunk(NamespaceId::new(8), chunk.name()).unwrap();
            assert_eq!(there, Some(chunk), "under the new namespace");
        }
    }
}
