//! The bodies of the apps that the shards of an archive called.
//!
//! A shard's log names them alone: they lie in the meta shard, whose history
//! the archive has too. A body is there as long as a replica of any shard may
//! need it to apply its log again (`specs/disuse`).

use std::fmt;
use std::sync::{Arc, LazyLock};

use oleaph_shard::ShardState;
use oleaph_storage::{Digest, KvState, Modules};

/// Finds the body of an app of a digest in the state of a meta shard, if it
/// is there.
pub type Find = fn(&KvState, Digest) -> Option<Vec<u8>>;

/// What makes a meta shard again, if it can.
type Making = Box<dyn FnOnce() -> Option<ShardState> + Send>;

/// The bodies in a meta shard, which is made again once one is asked for
/// that the process does not have.
pub(super) struct Library {
    meta: LazyLock<Option<ShardState>, Making>,
    find: Find,
}

impl Library {
    /// Those that `find` finds in what `remade` gives, if it makes one.
    pub(super) fn new(
        remade: impl FnOnce() -> Option<ShardState> + Send + 'static,
        find: Find,
    ) -> Self {
        let making: Making = Box::new(remade);
        let meta = LazyLock::new(making);
        Self { meta, find }
    }
}

impl fmt::Debug for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Library")
    }
}

impl Modules for Library {
    fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>> {
        let meta = self.meta.as_ref()?;
        Some((self.find)(meta.kv(), digest)?.into())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::{Digest, KvState, Library, Modules as _, ShardState};

    fn find(records: &KvState, digest: Digest) -> Option<Vec<u8>> {
        let body = records.get(digest.hex().as_bytes()).ok().flatten();
        body.map(std::borrow::Cow::into_owned)
    }

    #[test]
    fn a_library_has_the_bodies_that_the_meta_shard_had() {
        let [kept, gone] = [b"kept", b"gone"].map(|body| Digest::component(body));
        let made = Library::new(
            move || {
                let mut records = KvState::default();
                let batch = WriteBatch::new().put(kept.hex(), "kept");
                let _put = records.apply(Version::new(1), Command::Kv(batch));
                let shard = Shard::whole(SpaceId::DEFAULT, ShardId::META);
                Some(ShardState::new(shard, records))
            },
            find,
        );
        assert_eq!(format!("{made:?}"), "Library");
        assert_eq!(made.fetch(kept).as_deref(), Some(b"kept".as_slice()));
        assert_eq!(made.fetch(gone), None);
        let unmade = Library::new(|| None, find);
        assert_eq!(unmade.fetch(kept), None);
    }
}
