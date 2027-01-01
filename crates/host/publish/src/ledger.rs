//! What records the publishers of a space, and takes their versions.

use std::fmt::Display;
use std::future::Future;

use oleaph_crypto::ResistantKey;
use oleaph_jobs::{Ask, PublisherId};
use oleaph_makings::Makings;
use oleaph_meta::{Publication, Published, SpaceName, Standing};
use oleaph_objects::{Catalog, Store};
use oleaph_storage::{AppName, Digest, Editions, Lacked};

/// What a job shows for what it asks: whoever takes no node's word for it
/// checks it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warrant {
    token: String,
    key: Option<ResistantKey>,
    ask: Ask,
}

impl Warrant {
    /// `token`, for what `ask` says, with the `key` of a machine that signed it
    /// itself.
    pub(crate) const fn new(token: String, key: Option<ResistantKey>, ask: Ask) -> Self {
        Self { token, key, ask }
    }

    /// The token, as its service or the machine signed it.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The key that a machine showed.
    #[must_use]
    pub const fn key(&self) -> Option<&ResistantKey> {
        self.key.as_ref()
    }

    /// What is asked by it.
    #[must_use]
    pub const fn ask(&self) -> &Ask {
        &self.ask
    }
}

/// What came of a version that a job put.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Came {
    /// What the meta shard's records say, for a space whose nodes go by them.
    Recorded(Published),
    /// The space's own shards have it in place.
    Placed,
    /// They lack these parts. Nothing changed.
    Lacking(Vec<Lacked>),
    /// They count this many changes of the live version, which the job did not
    /// know. Nothing changed.
    Overtaken(u64),
}

/// The publishers of a space, or their versions, are not to be had.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unpublished {
    /// Who keeps them did not answer.
    #[error("{0}")]
    Unasked(String),
    /// The space's own shards do not take what a job brought.
    #[error("{0}")]
    Refused(String),
}

impl Unpublished {
    /// Who keeps them did not answer, for the reason `why`.
    #[must_use]
    pub fn unasked(why: impl Display) -> Self {
        Self::Unasked(why.to_string())
    }
}

/// The version of an app that a space's shards have live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    digest: Digest,
    makings: Option<Makings>,
}

impl Running {
    /// That of `digest`, which says `makings` of what it was built with and from.
    #[must_use]
    pub const fn new(digest: Digest, makings: Option<Makings>) -> Self {
        Self { digest, makings }
    }

    /// Which it is.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// What it says it was built with and from, if it does.
    #[must_use]
    pub fn into_makings(self) -> Option<Makings> {
        self.makings
    }
}

/// The records of the publishers: the meta shard's, or for a space whose
/// committee takes nobody's word, that space's own.
pub trait Ledger: Send + Sync + 'static {
    /// The publisher with the number `id` of the space called `space` as it
    /// stands, if it is one.
    fn standing(
        &self,
        space: &SpaceName,
        id: PublisherId,
    ) -> impl Future<Output = Result<Option<Standing>, Unpublished>> + Send;

    /// Puts the version that `publication` brings in place, for which its job
    /// showed `warrant`.
    fn publish(
        &self,
        space: &SpaceName,
        publication: Publication,
        warrant: Warrant,
    ) -> impl Future<Output = Result<Came, Unpublished>> + Send;

    /// The buckets of the space called `space`, if it is known.
    fn catalog(&self, space: &SpaceName) -> Option<Catalog<impl Store>>;

    /// The versions of `app` that the space called `space` keeps, if it has
    /// the app.
    fn editions(
        &self,
        space: &SpaceName,
        app: &AppName,
    ) -> impl Future<Output = Result<Option<Editions>, Unpublished>> + Send;

    /// The live version of `app` that the space called `space` has, if it has one, and
    /// what that says it was built with and from, if it does.
    fn running(
        &self,
        space: &SpaceName,
        app: &AppName,
    ) -> impl Future<Output = Result<Option<Running>, Unpublished>> + Send;
}
