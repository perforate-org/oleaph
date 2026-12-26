//! Reading what is copied, and putting what its places lack of it in bundles.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_client::ChunkName;
use oleaph_objects::{Moment, ObjectKey};
use oleaph_seal::Keyring;

use crate::keeper::line::Lines;
use crate::keeper::source::{Lies, Source, Wanted};
use crate::name::Kind;
use crate::page::Identity;
use crate::page::{Object, Placement};
use crate::place::aside;
use crate::sealed::bundle::Bundling;
use crate::state::{Objects, State};
use crate::trouble::Trouble;

/// How many chunks are asked for at once.
const ABREAST: usize = 8;

/// Something being read.
#[derive(Debug)]
pub(crate) struct Gathering<S> {
    source: S,
    /// What was read so far, and where a chunk lies at one place under way at
    /// least.
    held: State,
    /// Where the chunks lie that are to be packed anew, for those that are held
    /// nowhere else any more.
    loose: BTreeMap<ChunkName, Placement>,
    folder: String,
    ring: Arc<Keyring>,
    lines: Lines,
    /// Whether the bundles that no page names were looked into.
    orphans: Orphans,
    bundle: Option<Bundling>,
    /// The chunks in it.
    bundled: BTreeSet<ChunkName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Orphans {
    Unread,
    Read,
}

impl<S: Source> Gathering<S> {
    /// The reading of `source`, which is `of`, as of `through`, whose copies in `folder`
    /// are `lines`, and whose bundles `ring` seals.
    pub(crate) fn new(
        source: S,
        (of, through): (Identity, Moment),
        (lines, folder): (Lines, String),
        ring: Arc<Keyring>,
    ) -> Self {
        let [placed, loose] = lines.chunks();
        let held = State {
            of,
            through,
            objects: Objects::new(),
            placed,
            lacking: BTreeSet::new(),
        };
        Self {
            source,
            held,
            loose,
            folder,
            ring,
            lines,
            orphans: Orphans::Unread,
            bundle: None,
            bundled: BTreeSet::new(),
        }
    }

    /// Reads it all, and has every copy under way hold it.
    pub(crate) async fn gather(mut self) -> Result<Lines, Trouble> {
        let mut after = None;
        while !self.lines.is_over() {
            let entries = self.source.objects(after.as_ref()).await?;
            let Some((last, _)) = entries.last() else {
                break;
            };
            after = Some(last.clone());
            let again = self.take(entries).await?;
            let anew = self.entries(again).await?;
            let lacking = self.take(anew).await?;
            self.held.lacking.extend(lacking);
        }
        self.ship().await?;
        self.lines.hold(self.held).await?;
        Ok(self.lines)
    }

    /// The entries at `keys` as they are now: those put over or deleted since
    /// they were read are others, or none.
    async fn entries(&self, keys: Vec<ObjectKey>) -> Result<Vec<(ObjectKey, S::Record)>, Trouble> {
        let mut entries = Vec::new();
        for key in keys {
            let entry = self.source.object(&key).await?;
            entries.extend(entry.map(|entry| (key, entry)));
        }
        Ok(entries)
    }

    /// Takes the objects that `entries` record: those whose bodies cannot be
    /// read.
    async fn take(
        &mut self,
        entries: Vec<(ObjectKey, S::Record)>,
    ) -> Result<Vec<ObjectKey>, Trouble> {
        let mut unread = Vec::new();
        let mut taken = Vec::new();
        let mut wanted = Vec::new();
        for (key, entry) in entries {
            let known = self.unchanged(&key, &entry);
            let laid = match known {
                Some(object) => Some((object, Vec::new())),
                None => self.laid(&key, &entry).await?,
            };
            let Some((object, chunks)) = laid else {
                unread.push(key);
                continue;
            };
            wanted.extend(chunks);
            taken.push((key, object));
        }
        let lost = self.bundle(wanted).await?;
        for (key, object) in taken {
            if object.chunks().any(|chunk| lost.contains(&chunk)) {
                unread.push(key);
            } else {
                let _before = self.held.objects.insert(key, object);
            }
        }
        Ok(unread)
    }

    /// The object at `key` as a copy has it, when `entry` still records it and
    /// all of it lies at a place.
    fn unchanged(&self, key: &ObjectKey, entry: &S::Record) -> Option<Arc<Object>> {
        let is_placed = |chunk| self.held.placed.contains_key(&chunk);
        let fits =
            |object: &Object| self.source.is_of(object, entry) && object.chunks().all(is_placed);
        self.lines.object(key, fits)
    }

    /// The object at `key` that `entry` records, read anew, and its chunks.
    async fn laid(
        &self,
        key: &ObjectKey,
        entry: &S::Record,
    ) -> Result<Option<(Arc<Object>, Vec<Wanted>)>, Trouble> {
        let laid = self.source.lay(key, entry).await?;
        Ok(laid.map(|(object, chunks)| (Arc::new(object), chunks)))
    }

    /// Whether the chunk `name` lies at a place, or is about to.
    fn has(&self, name: &ChunkName) -> bool {
        self.held.placed.contains_key(name) || self.bundled.contains(name)
    }

    /// Puts those of `wanted` that no place has in bundles: those that are
    /// held nowhere.
    async fn bundle(&mut self, mut wanted: Vec<Wanted>) -> Result<BTreeSet<ChunkName>, Trouble> {
        wanted.retain(|wanted| !self.has(&wanted.name));
        if wanted.is_empty() {
            return Ok(BTreeSet::new());
        }
        if std::mem::replace(&mut self.orphans, Orphans::Read) == Orphans::Unread {
            self.held.placed.extend(self.lines.orphans().await?);
            wanted.retain(|wanted| !self.has(&wanted.name));
        }
        let mut once = BTreeSet::new();
        wanted.retain(|wanted| once.insert(wanted.name));
        let mut lost = BTreeSet::new();
        let mut wanted = wanted.into_iter();
        while !self.lines.is_over() {
            let asked: Vec<Wanted> = wanted.by_ref().take(ABREAST).collect();
            if asked.is_empty() {
                break;
            }
            for (name, bytes) in join_all(asked.into_iter().map(|one| self.fetch(one))).await {
                match bytes? {
                    Some(bytes) => self.push(name, &bytes).await?,
                    None => match self.loose.get(&name) {
                        Some(placed) => self.held.placed.extend([(name, *placed)]),
                        None => lost.extend([name]),
                    },
                }
            }
        }
        Ok(lost)
    }

    /// The bytes of `wanted`, if they are held.
    async fn fetch(&self, wanted: Wanted) -> (ChunkName, Result<Option<Vec<u8>>, Trouble>) {
        let bytes = match wanted.lies {
            Lies::Here(bytes) => Ok(Some(bytes)),
            Lies::There(key) => self.source.chunk(&key, wanted.name).await,
        };
        (wanted.name, bytes)
    }

    /// Puts the chunk `name` in the bundle being filled, once that has room.
    async fn push(&mut self, name: ChunkName, bytes: &[u8]) -> Result<(), Trouble> {
        if self
            .bundle
            .as_ref()
            .is_some_and(|bundle| !bundle.has_room(bytes.len()))
        {
            self.ship().await?;
        }
        let bundle = match &mut self.bundle {
            Some(bundle) => bundle,
            empty @ None => empty.insert(Bundling::new(&Kind::Bundle.within(&self.folder))?),
        };
        bundle.push(&self.ring, name, bytes)?;
        let _new = self.bundled.insert(name);
        Ok(())
    }

    /// Puts the bundle being filled at every place under way.
    async fn ship(&mut self) -> io::Result<()> {
        let Some(bundle) = self.bundle.take() else {
            return Ok(());
        };
        let ring = Arc::clone(&self.ring);
        let (file, placed) = aside(move || bundle.finish(&ring)).await??;
        self.lines.ship(file.name, file.bytes).await?;
        self.held.placed.extend(placed);
        self.bundled.clear();
        Ok(())
    }
}
