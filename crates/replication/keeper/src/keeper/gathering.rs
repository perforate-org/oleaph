//! Reading a bucket, and putting what its places lack of it in bundles.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_client::{Chunk, ChunkName};
use oleaph_objects::{Body, Contents, Entry, Moment, ObjectKey, Refused, Store};
use oleaph_seal::Keyring;

use crate::keeper::line::Lines;
use crate::page::name::Kind;
use crate::page::state::{Objects, State};
use crate::page::{Identity, Laid, Object, Placement};
use crate::place::aside;
use crate::sealed::bundle::Bundling;
use crate::trouble::Trouble;

/// How many chunks are asked for at once.
const ABREAST: usize = 8;

/// A bucket being read.
#[derive(Debug)]
pub(crate) struct Gathering<'c, S> {
    contents: &'c Contents<'c, S>,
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

/// A chunk that no place has.
#[derive(Debug)]
struct Wanted {
    name: ChunkName,
    source: Source,
}

/// Where a chunk is got from.
#[derive(Debug)]
enum Source {
    /// It was in the entry of its object.
    Here(Vec<u8>),
    /// It lies beside the shard of this object.
    Beside(ObjectKey),
}

impl<'c, S: Store> Gathering<'c, S> {
    /// The reading of the bucket `of` as of `through`, whose copies in `folder`
    /// are `lines`, and whose bundles `ring` seals.
    pub(crate) fn new(
        contents: &'c Contents<'c, S>,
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
            contents,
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
            let entries = self
                .contents
                .objects(&self.held.of.bucket, after.as_ref())
                .await?;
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
    async fn entries(&self, keys: Vec<ObjectKey>) -> Result<Vec<(ObjectKey, Entry)>, Refused> {
        let mut entries = Vec::new();
        for key in keys {
            let entry = self.contents.object(&self.held.of.bucket, &key).await?;
            entries.extend(entry.map(|entry| (key, entry)));
        }
        Ok(entries)
    }

    /// Takes the objects that `entries` record: those whose bodies cannot be
    /// read.
    async fn take(&mut self, entries: Vec<(ObjectKey, Entry)>) -> Result<Vec<ObjectKey>, Trouble> {
        let mut unread = Vec::new();
        let mut taken = Vec::new();
        let mut wanted = Vec::new();
        for (key, entry) in entries {
            let object = match self.unchanged(&key, &entry) {
                Some(object) => object,
                None => match self.lay(&key, &entry).await {
                    Ok((object, sources)) => {
                        wanted.extend(sources);
                        Arc::new(object)
                    }
                    Err(Refused::InvalidPart) => {
                        unread.push(key);
                        continue;
                    }
                    Err(refused) => return Err(refused.into()),
                },
            };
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
    fn unchanged(&self, key: &ObjectKey, entry: &Entry) -> Option<Arc<Object>> {
        let is_placed = |chunk| self.held.placed.contains_key(&chunk);
        let fits = |object: &Object| object.is_of(entry) && object.chunks().all(is_placed);
        self.lines.object(key, fits)
    }

    /// The object at `key` that `entry` records, and its chunks.
    async fn lay(&self, key: &ObjectKey, entry: &Entry) -> Result<(Object, Vec<Wanted>), Refused> {
        let mut wanted = Vec::new();
        let mut parts = Vec::new();
        let mut whole = Vec::new();
        for (number, body) in self.contents.bodies(&self.held.of.bucket, entry).await? {
            let chunks = match body {
                Body::Inline(bytes) if bytes.is_empty() => Vec::new(),
                Body::Inline(bytes) => {
                    let name = ChunkName::of(&bytes);
                    let source = Source::Here(bytes);
                    wanted.push(Wanted { name, source });
                    vec![name]
                }
                Body::Chunks(names) => {
                    wanted.extend(names.iter().map(|name| Wanted {
                        name: *name,
                        source: Source::Beside(key.clone()),
                    }));
                    names
                }
                // No part lies in parts, nor does this know another body.
                Body::Parts(_) | _ => return Err(Refused::Corrupt),
            };
            match number {
                Some(number) => parts.push((number, chunks)),
                None => whole = chunks,
            }
        }
        let laid = if parts.is_empty() {
            Laid::Whole(whole)
        } else {
            Laid::Parts(parts)
        };
        Ok((Object::of(entry, laid), wanted))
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
    async fn fetch(&self, wanted: Wanted) -> (ChunkName, Result<Option<Vec<u8>>, Refused>) {
        let bytes = match wanted.source {
            Source::Here(bytes) => Ok(Some(bytes)),
            Source::Beside(key) => {
                let chunk = self
                    .contents
                    .chunk((&self.held.of.bucket, &key), wanted.name)
                    .await;
                chunk.map(|chunk| chunk.map(Chunk::into_bytes))
            }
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
