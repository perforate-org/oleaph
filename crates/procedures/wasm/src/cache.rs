//! Compiled components kept on disk, so a process that starts again
//! reads them back instead of compiling them again.
//!
//! Each file holds the BLAKE3 hash of the compiled bytes, then the bytes,
//! named by the digest of the component's body and by the configuration
//! of the engine that compiled it. A file whose hash does not match, or
//! that the engine does not take, is dropped and the body compiled again:
//! a torn or stale file costs a compilation, never a wrong run.

use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::PathBuf;

use oleaph_storage::Digest;
use wasmtime::Engine;
use wasmtime::component::Component;

/// The bytes of the hash at the head of each file.
const HASHED: usize = blake3::OUT_LEN;

/// Where compiled components are kept, for one engine's configuration.
#[derive(Debug)]
pub(crate) struct Cache {
    dir: PathBuf,
    /// What names the configuration of the engine in each file's name.
    configured: String,
}

impl Cache {
    /// Components `engine` compiled, kept in `dir`.
    pub(crate) fn new(dir: PathBuf, engine: &Engine) -> Self {
        let mut hasher = DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut hasher);
        Self {
            dir,
            configured: format!("{:016x}", hasher.finish()),
        }
    }

    /// The component of `digest` as `engine` compiled it before, if it is
    /// kept whole.
    pub(crate) fn load(&self, engine: &Engine, digest: Digest) -> Option<Component> {
        let path = self.path(digest);
        let file = fs::read(&path).ok()?;
        let read = whole(&file).and_then(|compiled| {
            #[expect(
                unsafe_code,
                reason = "reading back a compiled component is unsafe in wasmtime"
            )]
            // SAFETY: wasmtime runs what it deserializes as machine code,
            // trusting it was its own serialization. The file is only ever
            // written by `store` below, from `Component::serialize`, into
            // the node's own directory, and its bytes here match the hash
            // written with them, so a torn or corrupted file never gets
            // this far. wasmtime itself refuses bytes another version or
            // configuration of the engine wrote.
            let component = unsafe { Component::deserialize(engine, compiled) };
            component.ok()
        });
        if read.is_none() {
            // Compiled again, and kept again.
            let _gone = fs::remove_file(&path);
        }
        read
    }

    /// Keeps `component`, compiled from the body of `digest`. A component
    /// that cannot be kept is compiled again when next needed.
    pub(crate) fn store(&self, digest: Digest, component: &Component) {
        let Ok(compiled) = component.serialize() else {
            return;
        };
        let path = self.path(digest);
        let written = path.with_extension("partial");
        let mut file = Vec::with_capacity(compiled.len().saturating_add(HASHED));
        file.extend_from_slice(blake3::hash(&compiled).as_bytes());
        file.extend_from_slice(&compiled);
        let kept = fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&written, &file))
            .and_then(|()| fs::rename(&written, &path));
        if kept.is_err() {
            let _gone = fs::remove_file(&written);
        }
    }

    fn path(&self, digest: Digest) -> PathBuf {
        self.dir
            .join(format!("{}-{}.cwasm", digest.hex(), self.configured))
    }
}

/// The compiled bytes `file` holds, if they match the hash ahead of them.
fn whole(file: &[u8]) -> Option<&[u8]> {
    let (hash, compiled) = file.split_at_checked(HASHED)?;
    (blake3::hash(compiled).as_bytes().as_slice() == hash).then_some(compiled)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oleaph_storage::Digest;
    use wasmtime::Engine;
    use wasmtime::component::Component;

    use super::Cache;
    use crate::limits::Limits;

    const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

    fn engine() -> Engine {
        Engine::new(&Limits::default().config()).unwrap()
    }

    #[test]
    fn a_component_kept_is_read_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().join("compiled"), &engine);
        let digest = Digest::of(GUEST);
        assert!(cache.load(&engine, digest).is_none(), "none kept yet");
        let compiled = Component::new(&engine, GUEST).unwrap();
        cache.store(digest, &compiled);
        let read = cache.load(&engine, digest).unwrap();
        assert_eq!(
            read.serialize().unwrap(),
            compiled.serialize().unwrap(),
            "the same component"
        );
        let files = fs::read_dir(dir.path().join("compiled")).unwrap().count();
        assert_eq!(files, 1, "no partial file left");
    }

    #[test]
    fn a_damaged_file_is_dropped_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().to_path_buf(), &engine);
        let digest = Digest::of(GUEST);
        cache.store(digest, &Component::new(&engine, GUEST).unwrap());
        let path = cache.path(digest);
        let mut file = fs::read(&path).unwrap();
        let last = file.len() - 1;
        file[last] ^= 1;
        fs::write(&path, &file).unwrap();
        assert!(cache.load(&engine, digest).is_none(), "a flipped bit");
        assert!(!path.exists(), "dropped, to be kept again");
        fs::write(&path, b"short").unwrap();
        assert!(cache.load(&engine, digest).is_none(), "shorter than a hash");
    }

    #[test]
    fn bytes_the_engine_does_not_take_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().to_path_buf(), &engine);
        let digest = Digest::of(GUEST);
        let forged = b"not what wasmtime wrote";
        let mut file = blake3::hash(forged).as_bytes().to_vec();
        file.extend_from_slice(forged);
        fs::write(cache.path(digest), &file).unwrap();
        assert!(
            cache.load(&engine, digest).is_none(),
            "hashed but not serialized"
        );
    }
}
