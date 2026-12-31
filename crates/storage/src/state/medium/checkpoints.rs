//! The checkpoints of keys kept in pages and of the graph kept beside
//! them, in a page space of its own: the two checkpoint as one.
//!
//! The graph's checkpoint is staged first ([`Stored::stage`]), then the
//! keys' checkpoint is made the newest with the graph's seq at the end of
//! its meta, then the graph's settles. Whatever a crash leaves, the keys'
//! newest checkpoint names the graph's that goes with it, which
//! [`Stored::open_at`] opens: see [`Paged::open`](crate::Paged::open).

use std::io;

use oleaph_graph::{Partitions, Stored, StoredError};
use oleaph_pages::PagesError;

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
        let Some(graph) = self.graph.freeze(partitions)? else {
            return Ok(None);
        };
        Ok(Some(Freezing { keys, graph }))
    }

    /// Makes `written` the newest checkpoint, the graph's and the keys'
    /// as one.
    ///
    /// # Errors
    ///
    /// When a list of files cannot be written: the last checkpoint then
    /// stays the newest, or, once the keys' was made the newest, the graph
    /// opens as theirs names it.
    pub fn install(&mut self, written: Written) -> Result<(), StoredError> {
        self.graph.stage(written.graph)?;
        self.keys.install(written.keys)?;
        self.graph.settle()
    }

    /// Has `partitions`, those that were frozen or a copy of them as it went
    /// on, find their pages in the files of the newest checkpoint: see
    /// [`Stored::rest`].
    ///
    /// # Errors
    ///
    /// When a graph does not open again.
    pub fn rest(&self, partitions: &mut Partitions) -> io::Result<()> {
        self.graph.rest(partitions)
    }

    /// As [`Checkpoints::rest`], and those pages leave memory.
    ///
    /// # Errors
    ///
    /// As [`Checkpoints::rest`].
    pub fn rest_alone(&self, partitions: &mut Partitions) -> io::Result<()> {
        self.graph.rest_alone(partitions)
    }

    /// A merge of the files of the keys and of the graph, once enough
    /// piled up in either.
    pub fn merging(&mut self) -> Option<Merging> {
        let merging = Merging {
            keys: self.keys.merging(),
            graph: self.graph.merging(),
        };
        (merging.keys.is_some() || merging.graph.is_some()).then_some(merging)
    }

    /// Installs a merge.
    ///
    /// # Errors
    ///
    /// When a list of files cannot be written.
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), StoredError> {
        if let Some(keys) = merged.keys {
            self.keys.install_merge(keys)?;
        }
        if let Some(graph) = merged.graph {
            self.graph.install_merge(graph)?;
        }
        Ok(())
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
    graph: oleaph_pages::Freezing,
}

impl Freezing {
    /// Writes both, durably.
    ///
    /// # Errors
    ///
    /// When a file cannot be written.
    pub fn write(self) -> Result<Written, PagesError> {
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
    graph: oleaph_pages::Written,
}

/// A merge of the files of keys, of their graph, or of both.
#[derive(Debug)]
#[must_use]
pub struct Merging {
    keys: Option<oleaph_pages::Merging>,
    graph: Option<oleaph_pages::Merging>,
}

impl Merging {
    /// Writes the merged files, durably.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        Ok(Merged {
            keys: self.keys.map(oleaph_pages::Merging::write).transpose()?,
            graph: self.graph.map(oleaph_pages::Merging::write).transpose()?,
        })
    }
}

/// A merge written, to be installed by [`Checkpoints::install_merge`].
#[derive(Debug)]
#[must_use]
pub struct Merged {
    keys: Option<oleaph_pages::Merged>,
    graph: Option<oleaph_pages::Merged>,
}
