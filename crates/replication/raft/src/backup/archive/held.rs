//! The chunks an archive keeps that the shards only name: they lie beside
//! the shards' histories, as the bodies of large objects do.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use oleaph_shard::NamespaceId;
use oleaph_vault::Excerpt;

use crate::backup::archive::format::Digest;
use crate::backup::archive::{Archive, Broken, Result, hex, named, number};

/// The chunks.
const HELD: &str = "held";

/// An empty file for each chunk that a look found no shard to name, put at
/// the first such look.
const GONE: &str = "gone";

/// The chunks of an archive that the shards of its namespaces name, each by
/// its namespace and the BLAKE3 hash of its bytes.
///
/// Nothing in a shard's log says when it stops naming one, as what a call
/// did is not there. So chunks go in two steps, as fossils do in
/// Duplicacy's collection (Chen et al., IEEE TCC 2020): a look that finds
/// one unnamed marks it, and it goes once the mark is as old as the first
/// moment to be kept. One put again loses its mark, and a shard names only
/// chunks that were put or that it names already.
#[derive(Debug, Clone)]
pub struct Held(Archive);

impl Held {
    /// Those of `archive`.
    #[must_use]
    pub const fn of(archive: Archive) -> Self {
        Self(archive)
    }

    /// The hashes of all of them, by namespace.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read.
    pub fn hashes(&self) -> Result<BTreeMap<NamespaceId, BTreeSet<Digest>>> {
        let mut hashes = BTreeMap::<_, BTreeSet<_>>::new();
        for name in self.0.vault.names(HELD)? {
            if let Some((namespace, hash)) = read(&name) {
                let _new = hashes.entry(namespace).or_default().insert(hash);
            }
        }
        Ok(hashes)
    }

    /// Keeps `chunk`, which a shard of `namespace` names or will.
    ///
    /// # Errors
    ///
    /// When the archive cannot be written.
    pub fn put(&self, namespace: NamespaceId, chunk: &[u8]) -> Result<()> {
        let hash = blake3::hash(chunk);
        if !self.keeps(namespace, hash.as_bytes())? {
            let name = file(namespace, hash.as_bytes());
            self.0.vault.put(HELD, &name, chunk)?;
        }
        Ok(())
    }

    /// Whether the chunk of `namespace` whose hash is `hash`, which a shard
    /// names or will, is there: from then on it is as one put now.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or changed.
    pub fn keeps(&self, namespace: NamespaceId, hash: &Digest) -> Result<bool> {
        let name = file(namespace, hash);
        self.0.vault.remove(GONE, &name)?;
        Ok(self.0.vault.holds(HELD, &name)?)
    }

    /// Adds those to `excerpt` that a shard may have named at `since` or
    /// after, or ever, if that is not given.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read.
    pub fn named(&self, since: Option<SystemTime>, excerpt: &mut Excerpt) -> Result<()> {
        let gone = self.0.vault.dated(GONE)?.into_iter();
        let gone = gone.filter(|(_, marked)| since.is_some_and(|since| *marked < since));
        let gone: BTreeSet<String> = gone.map(|(name, _)| name).collect();
        for name in self.0.vault.names(HELD)? {
            if !gone.contains(&name) {
                excerpt.add(HELD, name, is_named);
            }
        }
        Ok(())
    }

    /// The chunk of `namespace` whose hash is `hash`, unless it is not
    /// there, or damaged.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read.
    pub fn get(&self, namespace: NamespaceId, hash: &Digest) -> Result<Option<Vec<u8>>> {
        match self.0.get(HELD, &file(namespace, hash)) {
            Ok(chunk) => Ok(chunk.filter(|chunk| blake3::hash(chunk) == *hash)),
            Err(Broken::Damaged { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Marks the chunks of `namespace` that `is_named` says no shard names
    /// now, and removes those marked before `before`: how many it removed.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or changed.
    pub fn trim(
        &self,
        namespace: NamespaceId,
        is_named: impl Fn(&Digest) -> bool,
        before: SystemTime,
    ) -> Result<usize> {
        let vault = &self.0.vault;
        let gone: BTreeMap<String, SystemTime> = vault.dated(GONE)?.into_iter().collect();
        let mut removed = 0_usize;
        for name in vault.names(HELD)? {
            let Some((_, hash)) = read(&name).filter(|(of, _)| *of == namespace) else {
                continue;
            };
            match gone.get(&name) {
                Some(_) if is_named(&hash) => vault.remove(GONE, &name)?,
                None if !is_named(&hash) => vault.put(GONE, &name, &[])?,
                // Unless it was put again since.
                Some(marked) if *marked < before && vault.holds(GONE, &name)? => {
                    vault.remove(HELD, &name)?;
                    vault.remove(GONE, &name)?;
                    removed = removed.saturating_add(1);
                }
                Some(_) | None => {}
            }
        }
        Ok(removed)
    }
}

/// The name of the file of the chunk of `namespace` whose hash is `hash`.
fn file(namespace: NamespaceId, hash: &Digest) -> String {
    format!("{}-{}", named(namespace.get().into()), hex(hash))
}

/// What [`file`] named `name`.
fn read(name: &str) -> Option<(NamespaceId, Digest)> {
    let (namespace, hash) = name.split_once('-')?;
    let namespace = u32::try_from(number(namespace)?).ok()?;
    let hash = blake3::Hash::from_hex(hash).ok()?;
    Some((NamespaceId::new(namespace), hash.into()))
}

/// Whether `chunk` is the one that [`file`] named `name` for.
fn is_named(name: &str, chunk: &[u8]) -> bool {
    read(name).is_some_and(|(_, hash)| *blake3::hash(chunk).as_bytes() == hash)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use oleaph_shard::NamespaceId;
    use oleaph_vault::Excerpt;

    use super::Held;
    use crate::backup::archive::Archive;

    #[test]
    fn a_chunk_goes_long_after_no_shard_names_it() {
        let root = tempfile::tempdir().unwrap();
        let held = Held::of(Archive::new(root.path().to_owned()));
        let (one, other) = (NamespaceId::new(1), NamespaceId::new(2));
        let hash = |chunk: &[u8]| -> [u8; 32] { blake3::hash(chunk).into() };
        let (a, b) = (hash(b"a"), hash(b"b"));
        for (namespace, chunk) in [(one, b"a"), (one, b"b"), (one, b"a"), (other, b"a")] {
            held.put(namespace, chunk).unwrap();
        }
        let left = |namespace| {
            let hashes = held.hashes().unwrap();
            hashes.get(&namespace).map(|hashes| hashes.contains(&a))
        };
        assert_eq!(held.get(one, &a).unwrap().unwrap(), b"a");
        assert_eq!(held.get(other, &b).unwrap(), None);
        // Before any mark was made, and long after.
        let soon = SystemTime::UNIX_EPOCH;
        let later = soon + Duration::from_secs(1 << 34);
        let trim = |named: &[[u8; 32]], before| {
            held.trim(one, |name| named.contains(name), before).unwrap()
        };
        assert_eq!(trim(&[b], later), 0, "only marked");
        let marks = held.0.vault.dated(super::GONE).unwrap();
        let [(marked, at)] = &*marks else {
            panic!("only what no shard names: {marks:?}");
        };
        assert_eq!(*marked, super::file(one, &a));
        assert_eq!(trim(&[b], *at), 0, "not marked before");
        assert_eq!(trim(&[b], soon), 0, "marked since");
        assert_eq!(trim(&[a, b], later), 0, "named again");
        assert_eq!(trim(&[b], later), 0, "marked again");
        held.put(one, b"a").unwrap();
        assert_eq!(trim(&[b], later), 0, "put again, so marked again");
        assert!(held.keeps(one, &a).unwrap(), "there");
        assert_eq!(trim(&[b], later), 0, "asked for, so marked again");
        assert_eq!(left(one), Some(true));
        assert_eq!(trim(&[b], later), 1);
        assert_eq!((left(one), left(other)), (Some(false), Some(true)));
        assert_eq!(held.get(one, &a).unwrap(), None);
        assert!(!held.keeps(one, &a).unwrap(), "gone");
        held.put(one, b"a").unwrap();
        assert_eq!(trim(&[b], later), 0, "no mark was left");

        let name = super::file(one, &a);
        std::fs::write(root.path().join(super::HELD).join(name), "c").unwrap();
        assert_eq!(held.get(one, &a).unwrap(), None, "damaged");
    }

    #[test]
    fn an_excerpt_has_the_chunks_named_since_a_moment() {
        let root = tempfile::tempdir().unwrap();
        let held = Held::of(Archive::new(root.path().to_owned()));
        let one = NamespaceId::new(1);
        held.put(one, b"a").unwrap();
        held.put(one, b"b").unwrap();
        let b: [u8; 32] = blake3::hash(b"b").into();
        let soon = SystemTime::UNIX_EPOCH;
        assert_eq!(held.trim(one, |name| *name == b, soon).unwrap(), 0);
        let marked = held.0.vault.dated(super::GONE).unwrap().remove(0).1;
        let since_then = |since| {
            let mut files = Excerpt::default();
            held.named(since, &mut files).unwrap();
            files
        };
        let all = [b"a", b"b"].map(|chunk| super::file(one, blake3::hash(chunk).as_bytes()));
        let after = marked + Duration::from_secs(1);
        for (since, names) in [
            (None, &all[..]),
            (Some(soon), &all),
            (Some(marked), &all),
            (Some(after), &all[1..]),
        ] {
            let files = since_then(since);
            let has: Vec<_> = files.files().map(|(_, name, _)| name).collect();
            let mut names: Vec<_> = names.iter().map(String::as_str).collect();
            names.sort_unstable();
            assert_eq!(has, names, "{since:?}");
        }

        let vault = held.0.vault();
        let read = |name| since_then(None).read(vault, super::HELD, name);
        assert_eq!(read(&all[0]).unwrap(), b"a");
        std::fs::write(root.path().join(super::HELD).join(&all[0]), "c").unwrap();
        assert!(read(&all[0]).is_err(), "damaged");
    }
}
