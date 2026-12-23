//! Compiled components kept on disk, so a process that starts again
//! reads them back instead of compiling them again.
//!
//! Each file holds the BLAKE3 hash of the compiled bytes, then the bytes,
//! named by what it keeps ([`Named`]) and by the configuration
//! of the engine that compiled it. A file whose hash does not match, or
//! that the engine does not take, is dropped and the body compiled again:
//! a torn or stale file costs a compilation, never a wrong run.

use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

use oleaph_storage::Digest;
use wasmtime::component::Component;
use wasmtime::{Engine, Module};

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

    /// The component `named` as `engine` compiled it before, if it is
    /// kept whole.
    pub(crate) fn component(&self, engine: &Engine, named: Named<'_>) -> Option<Component> {
        match Self::read(engine, &self.path(named), Kind::Component)? {
            Read::Component(component) => Some(component),
            Read::Code(_) => None,
        }
    }

    /// Keeps `component`, compiled as `named`. A component that cannot be
    /// kept is compiled again when next needed.
    pub(crate) fn keep_component(&self, named: Named<'_>, component: &Component) {
        self.write(&self.path(named), component.serialize());
    }

    /// The code `named` as `engine` compiled it before, if it is kept
    /// whole.
    pub(crate) fn code(&self, engine: &Engine, named: Named<'_>) -> Option<Module> {
        match Self::read(engine, &self.path(named), Kind::Code)? {
            Read::Code(code) => Some(code),
            Read::Component(_) => None,
        }
    }

    /// Keeps `code`, compiled as `named`.
    pub(crate) fn keep_code(&self, named: Named<'_>, code: &Module) {
        self.write(&self.path(named), code.serialize());
    }

    /// What the file at `path` holds, read back as `kind`: if it is whole
    /// and `engine` takes it. A file that is not is dropped.
    fn read(engine: &Engine, path: &Path, kind: Kind) -> Option<Read> {
        let file = fs::read(path).ok()?;
        let read = whole(&file).and_then(|compiled| {
            #[expect(
                unsafe_code,
                reason = "reading back what wasmtime compiled is unsafe in wasmtime"
            )]
            // SAFETY: wasmtime runs what it deserializes as machine code,
            // trusting it was its own serialization. The file is only ever
            // written by `write` below, from what wasmtime serialized, into
            // the node's own directory, and its bytes here match the hash
            // written with them, so a torn or corrupted file never gets
            // this far. wasmtime itself refuses bytes another version or
            // configuration of the engine wrote, or of another kind.
            let deserialized = unsafe {
                match kind {
                    Kind::Component => {
                        Component::deserialize(engine, compiled).map(Read::Component)
                    }
                    Kind::Code => Module::deserialize(engine, compiled).map(Read::Code),
                }
            };
            deserialized.ok()
        });
        if read.is_none() {
            // Compiled again, and kept again.
            let _gone = fs::remove_file(path);
        }
        read
    }

    /// Writes what wasmtime `serialized` to `path`, whole or not at all.
    fn write(&self, path: &Path, serialized: wasmtime::Result<Vec<u8>>) {
        let Ok(compiled) = serialized else {
            return;
        };
        let written = path.with_extension("partial");
        let mut file = Vec::with_capacity(compiled.len().saturating_add(HASHED));
        file.extend_from_slice(blake3::hash(&compiled).as_bytes());
        file.extend_from_slice(&compiled);
        let kept = fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&written, &file))
            .and_then(|()| fs::rename(&written, path));
        if kept.is_err() {
            let _gone = fs::remove_file(&written);
        }
    }

    fn path(&self, named: Named<'_>) -> PathBuf {
        let name = match named {
            Named::Whole(digest) => digest.hex(),
            Named::Parted(digest) => format!("{}-parted", digest.hex()),
            Named::Code(name) => name.to_owned(),
        };
        self.dir.join(format!("{name}-{}.cwasm", self.configured))
    }
}

/// What a file is read back as.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Component,
    Code,
}

/// A file read back.
enum Read {
    Component(Component),
    Code(Module),
}

/// What a file keeps, compiled.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Named<'a> {
    /// The component whose body has this digest, compiled whole.
    Whole(Digest),
    /// That component parted from its code ([`crate::components::parted`]).
    Parted(Digest),
    /// The code of parted components, by the name they import it as.
    Code(&'a str),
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

    use super::{Cache, Named};
    use crate::limits::Limits;

    const GUEST: &[u8] = include_bytes!("../../tests/guest.wasm");

    fn engine() -> Engine {
        Engine::new(&Limits::default().config()).unwrap()
    }

    #[test]
    fn a_component_kept_is_read_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().join("compiled"), &engine);
        let digest = Digest::component(GUEST);
        assert!(
            cache.component(&engine, Named::Whole(digest)).is_none(),
            "none kept yet"
        );
        let compiled = Component::new(&engine, GUEST).unwrap();
        cache.keep_component(Named::Whole(digest), &compiled);
        let read = cache.component(&engine, Named::Whole(digest)).unwrap();
        assert_eq!(
            read.serialize().unwrap(),
            compiled.serialize().unwrap(),
            "the same component"
        );
        let files = fs::read_dir(dir.path().join("compiled")).unwrap().count();
        assert_eq!(files, 1, "no partial file left");
    }

    #[test]
    fn the_code_of_parted_components_is_kept_apart_from_them() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().to_path_buf(), &engine);
        let parted = crate::components::parted::Parted::of(GUEST).unwrap();
        let named = Named::Code(parted.name());
        assert!(cache.code(&engine, named).is_none(), "none kept yet");
        let code = wasmtime::Module::new(&engine, parted.code()).unwrap();
        cache.keep_code(named, &code);
        let digest = Digest::component(GUEST);
        assert!(
            cache.component(&engine, Named::Parted(digest)).is_none(),
            "not the component"
        );
        assert!(
            cache.component(&engine, named).is_none(),
            "nor read back as one"
        );
        let component = Component::new(&engine, parted.component()).unwrap();
        cache.keep_component(Named::Parted(digest), &component);
        assert!(
            cache.component(&engine, Named::Whole(digest)).is_none(),
            "not the whole component"
        );
        assert_eq!(
            cache
                .component(&engine, Named::Parted(digest))
                .unwrap()
                .serialize()
                .unwrap(),
            component.serialize().unwrap(),
            "the parted component"
        );
        cache.keep_code(named, &code);
        assert_eq!(
            cache.code(&engine, named).unwrap().serialize().unwrap(),
            code.serialize().unwrap(),
            "the code"
        );
        assert!(
            cache.code(&engine, Named::Parted(digest)).is_none(),
            "a component is not read back as code"
        );
    }

    #[test]
    fn a_damaged_file_is_dropped_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().to_path_buf(), &engine);
        let digest = Digest::component(GUEST);
        cache.keep_component(
            Named::Whole(digest),
            &Component::new(&engine, GUEST).unwrap(),
        );
        let path = cache.path(Named::Whole(digest));
        let mut file = fs::read(&path).unwrap();
        let last = file.len() - 1;
        file[last] ^= 1;
        fs::write(&path, &file).unwrap();
        assert!(
            cache.component(&engine, Named::Whole(digest)).is_none(),
            "a flipped bit"
        );
        assert!(!path.exists(), "dropped, to be kept again");
        fs::write(&path, b"short").unwrap();
        assert!(
            cache.component(&engine, Named::Whole(digest)).is_none(),
            "shorter than a hash"
        );
    }

    #[test]
    fn bytes_the_engine_does_not_take_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine();
        let cache = Cache::new(dir.path().to_path_buf(), &engine);
        let digest = Digest::component(GUEST);
        let forged = b"not what wasmtime wrote";
        let mut file = blake3::hash(forged).as_bytes().to_vec();
        file.extend_from_slice(forged);
        fs::write(cache.path(Named::Whole(digest)), &file).unwrap();
        assert!(
            cache.component(&engine, Named::Whole(digest)).is_none(),
            "hashed but not serialized"
        );
    }
}
