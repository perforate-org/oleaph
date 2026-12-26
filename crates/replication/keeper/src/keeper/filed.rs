//! Some files of a vault as something to copy: each an object, at the key that
//! its folder and name make.

use std::collections::BTreeMap;
use std::io;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_client::ChunkName;
use oleaph_objects::{ETag, Moment, ObjectKey};
use oleaph_vault::{Excerpt, Vault};

use crate::keeper::source::{Lies, Source, Wanted};
use crate::page::{Laid, Object};
use crate::place::aside;
use crate::trouble::Trouble;

/// How many files are read at once.
const ABREAST: usize = 8;

/// How many bytes of a file make a chunk: what is longer lies in several.
const CHUNK: usize = 1 << 20;

/// What files are, as an object says it.
const BYTES: &str = "application/octet-stream";

/// The files of a vault that an excerpt names.
#[derive(Debug)]
pub(crate) struct Filed {
    vault: Arc<dyn Vault>,
    files: Arc<Excerpt>,
    keys: BTreeMap<ObjectKey, File>,
    /// The moment they are of.
    at: Moment,
}

/// A file of an excerpt.
#[derive(Debug, Clone)]
pub(crate) struct File {
    folder: String,
    name: String,
    /// What it was, if it is put over again and again.
    had: Option<ETag>,
}

impl Filed {
    /// The files `files` of `vault`, which are of the moment `at`.
    pub(crate) fn new(vault: Arc<dyn Vault>, files: Excerpt, at: Moment) -> io::Result<Self> {
        let keys = files.files().map(|(folder, name, had)| {
            let key = format!("{folder}/{name}").parse();
            let file = File {
                folder: folder.to_owned(),
                name: name.to_owned(),
                had: had.map(ETag::of),
            };
            Ok((key.map_err(io::Error::other)?, file))
        });
        let keys = keys.collect::<io::Result<_>>()?;
        Ok(Self {
            vault,
            files: Arc::new(files),
            keys,
            at,
        })
    }
}

impl Source for Filed {
    type Record = File;

    async fn objects(&self, after: Option<&ObjectKey>) -> Result<Vec<(ObjectKey, File)>, Trouble> {
        let from = after.map_or(Bound::Unbounded, Bound::Excluded);
        let files = self.keys.range((from, Bound::Unbounded)).take(ABREAST);
        Ok(files
            .map(|(key, file)| (key.clone(), file.clone()))
            .collect())
    }

    async fn object(&self, key: &ObjectKey) -> Result<Option<File>, Trouble> {
        Ok(self.keys.get(key).cloned())
    }

    fn is_of(&self, object: &Object, record: &File) -> bool {
        // One that is put once is the same under its name.
        record.had.is_none_or(|had| object.etag == had)
    }

    /// What it cannot read fails the copy: without one of its files, the others
    /// say nothing.
    async fn lay(
        &self,
        _key: &ObjectKey,
        record: &File,
    ) -> Result<Option<(Object, Vec<Wanted>)>, Trouble> {
        let (vault, files, file) = (
            Arc::clone(&self.vault),
            Arc::clone(&self.files),
            record.clone(),
        );
        let read = move || files.read(vault.as_ref(), &file.folder, &file.name);
        let bytes = aside(read).await??;
        let wanted = bytes.chunks(CHUNK).map(|chunk| Wanted {
            name: ChunkName::of(chunk),
            lies: Lies::Here(chunk.to_vec()),
        });
        let wanted: Vec<_> = wanted.collect();
        let object = Object {
            size: len(&bytes),
            content_type: BYTES.to_owned(),
            etag: ETag::of(&bytes),
            metadata: Vec::new(),
            created: self.at,
            laid: Laid::Whole(wanted.iter().map(|chunk| chunk.name).collect()),
        };
        Ok(Some((object, wanted)))
    }

    /// Each is read with its file.
    async fn chunk(&self, _key: &ObjectKey, _name: ChunkName) -> Result<Option<Vec<u8>>, Trouble> {
        Ok(None)
    }
}

fn len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::UNIX_EPOCH;

    use oleaph_client::ChunkName;
    use oleaph_objects::Moment;
    use oleaph_vault::{Directory, Excerpt};

    use super::Filed;
    use crate::keeper::source::Source as _;

    #[tokio::test]
    async fn a_file_is_found_by_its_key_and_read_as_a_whole() {
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(Directory::new(root.path().to_owned()));
        let mut files = Excerpt::default();
        files.add_as("log", "a".to_owned(), b"bytes".to_vec());
        let source = Filed::new(vault, files, Moment::of(UNIX_EPOCH)).unwrap();
        let (key, other) = ("log/a".parse().unwrap(), "log/b".parse().unwrap());
        let file = source.object(&key).await.unwrap().unwrap();
        assert_eq!((&*file.folder, &*file.name), ("log", "a"));
        assert!(source.object(&other).await.unwrap().is_none());
        let (object, wanted) = source.lay(&key, &file).await.unwrap().unwrap();
        assert_eq!((object.size, wanted.len()), (5, 1));
        let alone = source.chunk(&key, ChunkName::of(b"bytes")).await.unwrap();
        assert_eq!(alone, None, "it came with its file");
    }
}
