//! How chunks follow keys that move to another namespace. What moves the
//! keys of a catalog moves its entries alone; the chunks they name lie
//! apart, by namespace, so they are copied beside it: those named before
//! the keys move, and then those put while they did.

use std::collections::BTreeSet;
use std::time::SystemTime;

use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use oleaph_client::{ChunkName, Direct, Error, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::{End, Span};

use super::marking::{Marking, Marks};
use crate::catalog::{Catalog, Refused, past};
use crate::store::keys::Keys;

/// Where every key of a catalog starts.
const CATALOG: &[u8] = b"objects/";

/// How many chunks are copied at once.
const AT_ONCE: usize = 4;

/// The most times the chunks named are copied before the keys move, each
/// for those put during the last.
const PASSES: usize = 8;

/// The chunks that follow the keys of a span from one namespace to
/// another: [`Following::begin`] before the keys move, and
/// [`Following::finish`] once they did.
#[derive(Debug)]
#[must_use = "chunks put while the keys move are left behind until it finishes"]
pub struct Following<'a, S> {
    shards: &'a S,
    from: NamespaceId,
    into: NamespaceId,
    span: &'a Span,
    /// The chunks the target has.
    there: BTreeSet<ChunkName>,
}

impl<'a, S: Shards> Following<'a, S> {
    /// Copies the chunks that the catalog of the namespace `from` names in
    /// `span`, and that of `into` does not, to the shards of `into` that
    /// are to hold the keys that name them.
    ///
    /// # Errors
    ///
    /// When a catalog was not read, or a chunk not copied: the keys are
    /// not to move then.
    pub async fn begin(
        shards: &'a S,
        (from, into): (NamespaceId, NamespaceId),
        span: &'a Span,
    ) -> Result<Self, Refused> {
        let mut following = Self {
            shards,
            from,
            into,
            span,
            there: BTreeSet::new(),
        };
        following.there = following
            .named(into)
            .await?
            .iter()
            .map(|(name, _)| name)
            .collect();
        for _ in 0..PASSES {
            let named = following.named(from).await?;
            if following.copy(&named).await? == 0 {
                break;
            }
        }
        Ok(following)
    }

    /// Copies the chunks that the catalog of the target names in the span
    /// and that were put while the keys moved: how many. The nodes that
    /// held them keep them for [`GRACE`](super::marking::GRACE) after they
    /// were put, so it may be called again when it failed.
    ///
    /// # Errors
    ///
    /// When the catalog was not read, or a chunk not copied.
    pub async fn finish(&mut self) -> Result<u64, Refused> {
        let named = self.named(self.into).await?;
        self.copy(&named).await
    }

    /// The chunks the catalog of `namespace` names in the span.
    async fn named(&self, namespace: NamespaceId) -> Result<Marks, Refused> {
        let end = End::Before(past(CATALOG));
        if !Span::new(CATALOG, end).is_some_and(|all| all.overlaps(self.span)) {
            return Ok(Marks::default());
        }
        let catalog = Catalog::new(Keys::of(self.shards, namespace));
        // As of long ago: it only reads.
        let marks = Marking::of(&catalog).mark(SystemTime::UNIX_EPOCH).await?;
        let within = |name| {
            let keys = marks.keys(name).filter(|key| self.span.contains(key));
            keys.map(move |key| (name, key.to_vec()))
        };
        Ok(marks.iter().flat_map(|(name, _)| within(name)).collect())
    }

    /// Copies the chunks of `named` that the target lacks to every shard of
    /// it that is to keep them: how many.
    async fn copy(&mut self, named: &Marks) -> Result<u64, Refused> {
        let new = named
            .iter()
            .map(|(name, _)| name)
            .filter(|name| !self.there.contains(name));
        let new: Vec<ChunkName> = new.collect();
        let copied: Vec<ChunkName> = stream::iter(new)
            .map(|name| self.copy_one(named, name))
            .buffer_unordered(AT_ONCE)
            .try_collect()
            .await?;
        let count = u64::try_from(copied.len()).unwrap_or(u64::MAX);
        self.there.extend(copied);
        Ok(count)
    }

    /// Copies the chunk `name` to the shards that hold the keys `named` has
    /// it at.
    async fn copy_one(&self, named: &Marks, name: ChunkName) -> Result<ChunkName, Refused> {
        let direct = Direct::new(self.shards);
        let mut shards = BTreeSet::new();
        let mut chunk = None;
        for key in named.keys(name) {
            if !shards.insert(self.shards.locate(self.into, key)) {
                continue;
            }
            let copied = match chunk {
                Some(copied) => copied,
                None => direct
                    .chunk(self.from, Some(key), name)
                    .await
                    .map_err(|error| unreached(&error))?
                    .ok_or(Refused::Lost)?,
            };
            let _name = direct
                .hold(self.into, key, &copied)
                .await
                .map_err(|error| unreached(&error))?;
            chunk = Some(copied);
        }
        Ok(name)
    }
}

/// The failure that `error` of the client is.
fn unreached(error: &Error) -> Refused {
    Refused::Store(crate::store::Failed::new(error.to_string()))
}
