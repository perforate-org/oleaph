//! The checkpoints of keys kept in pages and of the graph kept beside
//! them, in a page space of its own: the two checkpoint as one.
//!
//! The graph's checkpoint is staged first ([`Stored::stage`]), then the
//! keys' checkpoint is made the newest with the graph's seq at the end of
//! its meta, then the graph's settles. Whatever a crash leaves, the keys'
//! newest checkpoint names the graph's that goes with it, which
//! [`Stored::open_at`] opens: see [`Paged::open`](crate::Paged::open).

use std::path::Path;

use oleaph_graph::{Checkpointed, Partitions, Staged, Staging, Stored, StoredError};
use oleaph_pages::{GoesOn, Listed, Listing, PagesError, Replaced};

/// The directory, in that of the keys' pages, of the graph's.
pub(super) const GRAPH: &str = "graph";

/// How many bytes the graph's seq takes at the end of the keys' meta.
const SEQ: usize = 8;

/// The checkpoints of a store of keys in pages and of its graph: what
/// [`Medium::checkpoints`](super::Medium::checkpoints) lends. They change
/// no key and no partition.
#[derive(Debug)]
pub struct Checkpoints<'t> {
    keys: oleaph_tree::Checkpoints<'t>,
    graph: &'t mut Stored,
}

impl<'t> Checkpoints<'t> {
    /// The checkpoints of `keys` and of `graph`, beside them.
    pub(in crate::state) const fn new(
        keys: oleaph_tree::Checkpoints<'t>,
        graph: &'t mut Stored,
    ) -> Self {
        Self { keys, graph }
    }

    /// Sets the pages changed since the last freeze aside, the keys' and
    /// those of `partitions`, to be written as the next checkpoint with
    /// `meta`. `None` while the last one frozen was not made the newest.
    ///
    /// # Errors
    ///
    /// When the keys' head or a partition's page cannot be written.
    pub fn freeze(
        &mut self,
        mut meta: Vec<u8>,
        partitions: &Partitions,
    ) -> Result<Option<Freezing>, StoredError> {
        let Some(next) = self.graph.seq().checked_add(1) else {
            return Err(StoredError::Pages(PagesError::Stale));
        };
        meta.extend_from_slice(&next.to_le_bytes());
        let Some(keys) = self.keys.freeze(meta)? else {
            return Ok(None);
        };
        let Some(graph) = self.graph.freeze(partitions) else {
            return Ok(None);
        };
        Ok(Some(Freezing { keys, graph }))
    }

    /// Gives up the checkpoint last frozen, as a file of it could not be
    /// written: its pages go into the next one, which may be frozen from now
    /// on.
    pub fn thaw(&mut self) {
        self.keys.thaw();
        self.graph.thaw();
    }

    /// Goes on now that `from`, the directory of the keys' pages with that of
    /// the graph's in it, was moved to `to`. No page is being written
    /// meanwhile.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        self.keys.moved(from, to);
        self.graph.moved(from, to);
    }

    /// Makes `written` the newest checkpoint, the graph's and the keys'
    /// as one.
    ///
    /// # Errors
    ///
    /// When a list of files cannot be written: the last checkpoint then
    /// stays the newest, or, once the keys' was made the newest, the graph
    /// opens as theirs names it. It is then to be [thawed](Self::thaw).
    pub fn install(&mut self, written: Written) -> Result<(), StoredError> {
        let named = self.naming(written)?.write()?;
        let parting = self.named(named)?;
        let parted = parting.write()?;
        self.parted(parted)
    }

    /// What makes `written` the newest checkpoint, to be written outside any
    /// lock on the store and [told back](Self::named).
    ///
    /// # Errors
    ///
    /// When it is not what was last frozen.
    pub fn naming(&self, written: Written) -> Result<Naming, StoredError> {
        Ok(Naming {
            graph: self.graph.staging(written.graph)?,
            keys: self.keys.installing(written.keys)?,
        })
    }

    /// Goes by the checkpoint `named`: what settles it comes back, to be
    /// written outside any lock on the store and [told back](Self::parted).
    ///
    /// # Errors
    ///
    /// When another came between.
    pub fn named(&mut self, named: Named) -> Result<Parting, StoredError> {
        let replaced = [
            self.graph.staged(named.graph)?,
            self.keys.listed(named.keys)?,
        ];
        Ok(Parting {
            graph: self.graph.settling()?,
            replaced,
        })
    }

    /// Goes by the checkpoint `parted`.
    ///
    /// # Errors
    ///
    /// When another came between.
    pub fn parted(&mut self, parted: Parted) -> Result<(), StoredError> {
        match parted.0 {
            Some(graph) => Ok(self.graph.listed(graph)?.remove()?),
            None => Ok(()),
        }
    }

    /// How far the merges of the files of either are behind: see
    /// [`Pages::strain`](oleaph_pages::Pages::strain).
    #[must_use]
    pub fn strain(&self) -> u32 {
        self.keys.strain().max(self.graph.strain())
    }

    /// The pages of the newest checkpoint of the graph, for those that did
    /// not change since to be found in its files: see [`Stored::resting`].
    #[must_use]
    pub fn resting(&self) -> Checkpointed {
        self.graph.resting()
    }

    /// The next merge of the files of the keys, or else of the graph, once
    /// enough piled up in either. Several may be under way, each of other
    /// files.
    pub fn merging(&mut self) -> Option<Merging> {
        let keys = self.keys.merging().map(Merging::Keys);
        keys.or_else(|| self.graph.merging().map(Merging::Graph))
    }

    /// Installs a merge.
    ///
    /// # Errors
    ///
    /// When a list of files cannot be written.
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), StoredError> {
        let folded = self.folding(merged)?.write()?;
        Ok(self.folded(folded)?.remove()?)
    }

    /// What installs `merged`, to be written outside any lock on the store
    /// and [told back](Self::folded).
    ///
    /// # Errors
    ///
    /// When the files it merged are no longer those of the store.
    pub fn folding(&self, merged: Merged) -> Result<Folding, StoredError> {
        Ok(match merged {
            Merged::Keys(keys) => Folding::Keys(self.keys.merged(keys)?),
            Merged::Graph(graph) => Folding::Graph(self.graph.merged(graph)?),
        })
    }

    /// Goes by the files `folded` names: those it replaced come back, to be
    /// removed outside any lock on the store.
    ///
    /// # Errors
    ///
    /// When a checkpoint came between.
    pub fn folded(&mut self, folded: Folded) -> Result<Unlisted, StoredError> {
        Ok(Unlisted(match folded {
            Folded::Keys(keys) => self.keys.listed(keys)?,
            Folded::Graph(graph) => self.graph.listed(graph)?,
        }))
    }
}

/// The lists that make a checkpoint the newest: see
/// [`Checkpoints::naming`].
#[derive(Debug)]
#[must_use = "a checkpoint counts once its lists are written and told back"]
pub struct Naming {
    graph: Staging,
    keys: Listing,
}

impl Naming {
    /// Writes them, durably, in an order that a crash between leaves the
    /// checkpoint before, whole, or this one.
    ///
    /// # Errors
    ///
    /// When one cannot be written.
    pub fn write(self) -> Result<Named, StoredError> {
        Ok(Named {
            graph: self.graph.write()?,
            keys: self.keys.write()?,
        })
    }
}

/// Such lists written: see [`Checkpoints::named`].
#[derive(Debug)]
#[must_use = "the store goes by the checkpoint before until it is told"]
pub struct Named {
    graph: Staged,
    keys: Listed,
}

/// The list that settles a checkpoint made the newest, and what the store let
/// go of for it: see [`Checkpoints::named`].
#[derive(Debug)]
#[must_use = "no other checkpoint is frozen until it is settled"]
pub struct Parting {
    graph: Option<Listing>,
    replaced: [Replaced; 2],
}

impl Parting {
    /// Writes it, durably, and drops what was let go of.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn write(self) -> Result<Parted, StoredError> {
        let graph = self.graph.map(Listing::write).transpose()?;
        self.replaced.into_iter().try_for_each(Replaced::remove)?;
        Ok(Parted(graph))
    }
}

/// Such a list written: see [`Checkpoints::parted`].
#[derive(Debug)]
#[must_use = "no other checkpoint is frozen until the store is told"]
pub struct Parted(Option<Listed>);

/// The list that puts a merged file in place: see [`Checkpoints::folding`].
#[derive(Debug)]
#[must_use = "a merge counts once its list is written and told back"]
#[non_exhaustive]
pub enum Folding {
    /// Of the keys.
    Keys(Listing),
    /// Of the graph.
    Graph(Listing),
}

impl Folding {
    /// Writes it, durably.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn write(self) -> Result<Folded, PagesError> {
        Ok(match self {
            Self::Keys(list) => Folded::Keys(list.write()?),
            Self::Graph(list) => Folded::Graph(list.write()?),
        })
    }
}

/// Such a list written: see [`Checkpoints::folded`].
#[derive(Debug)]
#[must_use = "the store reads the files merged until it is told"]
#[non_exhaustive]
pub enum Folded {
    /// Of the keys.
    Keys(Listed),
    /// Of the graph.
    Graph(Listed),
}

/// The files that a merge replaced: see [`Checkpoints::folded`].
#[derive(Debug)]
#[must_use = "the files stay until they are removed"]
pub struct Unlisted(Replaced);

impl Unlisted {
    /// Removes them.
    ///
    /// # Errors
    ///
    /// When one cannot be removed.
    pub fn remove(self) -> Result<(), PagesError> {
        self.0.remove()
    }
}

/// The meta a checkpoint of keys was given, and the seq of the graph's
/// checkpoint that goes with it, which [`Checkpoints::freeze`] put after
/// it: `None` when there is none.
pub(in crate::state) fn split(meta: &[u8]) -> Option<(&[u8], u64)> {
    let (meta, seq) = meta.split_at_checked(meta.len().checked_sub(SEQ)?)?;
    Some((meta, u64::from_le_bytes(seq.try_into().ok()?)))
}

/// A checkpoint of keys and of their graph set aside, to be written on
/// any thread while both go on changing.
#[derive(Debug)]
#[must_use]
pub struct Freezing {
    keys: oleaph_pages::Freezing,
    graph: oleaph_graph::Freezing,
}

impl Freezing {
    /// Writes both, durably.
    ///
    /// # Errors
    ///
    /// When a file cannot be written.
    pub fn write(self) -> Result<Written, StoredError> {
        // The keys first, which name the graph's: see [`Pages::thaw`].
        //
        // [`Pages::thaw`]: oleaph_pages::Pages::thaw
        Ok(Written {
            keys: self.keys.write()?,
            graph: self.graph.write()?,
        })
    }
}

/// A checkpoint of keys and of their graph written, to be installed by
/// [`Checkpoints::install`].
#[derive(Debug)]
#[must_use]
pub struct Written {
    keys: oleaph_pages::Written,
    graph: oleaph_graph::Written,
}

/// A merge of the files of keys, or of their graph.
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum Merging {
    /// Of the keys.
    Keys(oleaph_pages::Merging),
    /// Of the graph.
    Graph(oleaph_pages::Merging),
}

impl Merging {
    /// Writes the merged file.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        self.write_while(&|| Ok(()))
    }

    /// As [`Merging::write`], but only while it `goes_on`.
    ///
    /// # Errors
    ///
    /// As [`Merging::write`], and that of `goes_on`.
    pub fn write_while(self, goes_on: GoesOn<'_>) -> Result<Merged, PagesError> {
        Ok(match self {
            Self::Keys(merging) => Merged::Keys(merging.write_while(goes_on)?),
            Self::Graph(merging) => Merged::Graph(merging.write_while(goes_on)?),
        })
    }
}

/// A merge written, to be installed by [`Checkpoints::install_merge`].
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum Merged {
    /// Of the keys.
    Keys(oleaph_pages::Merged),
    /// Of the graph.
    Graph(oleaph_pages::Merged),
}
