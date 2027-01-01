//! Cutting a state held as it is, a chunk at a time, while entries go on
//! applying to it.

use oleaph_graph::Partitions;
use oleaph_storage::{Cut, Held, KvStateOn, Medium, Uncut};

use super::mark::{Mark, Marked};
use crate::shard::Shard;

/// What begins a chunk of the graph's pages: a count of keys no chunk of
/// keys has.
pub(super) const PAGES: [u8; 8] = 0_u64.to_le_bytes();

/// Where cutting a held state a chunk at a time goes on: see
/// [`Cursor::hold`].
#[derive(Debug)]
pub(super) struct Cursor {
    shard: Shard,
    /// The head, encoded when the state was held, until it is cut.
    head: Option<Vec<u8>>,
    /// The keys as held, until they are all cut.
    held: Option<Held>,
    /// The graph as held: a copy that shares its pages.
    graph: Partitions,
    /// The last page cut.
    pages: Option<oleaph_graph::Mark>,
}

impl Cursor {
    /// Holds the state of `shard` as it is: `head` is its head, `kv` its
    /// keys, and `graph` its graph.
    pub(super) fn hold<M: Medium>(
        shard: &Shard,
        head: Vec<u8>,
        kv: &mut KvStateOn<M>,
        graph: &Partitions,
    ) -> Self {
        Self {
            shard: shard.clone(),
            head: Some(head),
            held: Some(kv.hold()),
            graph: graph.clone(),
            pages: None,
        }
    }

    /// The next chunk of the held state, with its mark, or `None` past the last, cut from
    /// the keys `kv` of the shard, which is `shard` now.
    ///
    /// # Errors
    ///
    /// [`Uncut::Moved`] when the shard split, or its state was replaced or
    /// held again, since: hold it again. [`Uncut::Io`] when a key or value
    /// is too long for its prefix.
    pub(super) fn next_chunk<M: Medium>(
        &mut self,
        shard: &Shard,
        kv: &mut KvStateOn<M>,
    ) -> Result<Option<Marked>, Uncut> {
        if *shard != self.shard {
            return Err(Uncut::Moved);
        }
        if let Some(head) = self.head.take() {
            return Ok(Some((head, Mark::Head)));
        }
        if let Some(held) = &mut self.held {
            if let Some((chunk, key)) = kv.next_chunk(held, Cut::DEFAULT)? {
                return Ok(Some((chunk, Mark::Key(key))));
            }
            self.held = None;
        }
        Ok(self.graph.chunk_after(self.pages).map(|(chunk, mark)| {
            self.pages = Some(mark);
            (paged(&chunk), Mark::Pages(mark))
        }))
    }
}

/// A chunk of the graph's pages as the state's chunks carry it.
pub(super) fn paged(chunk: &[u8]) -> Vec<u8> {
    [PAGES.as_slice(), chunk].concat()
}
