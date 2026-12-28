//! What a call runs, and what it may use as it does.

use std::sync::Arc;
use std::time::Duration;

use oleaph_data::Format;

use crate::command::body::{Access, Digest};
use crate::command::install::{Allowance, Bodies, Fuel, Heap, Release};
use crate::command::outcall::Response;
use crate::command::outcall::journal::{self, Noting};
use crate::command::script::graphing::Graphing;
use crate::command::script::seek::Searched;
use crate::command::script::{Holding, Session};
use crate::outcome::Abort;

/// The body of a script or component a call runs, with its digest, and
/// what it may use as it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body<'body> {
    digest: Digest,
    bytes: &'body [u8],
    allowance: Allowance,
    awaited: Awaited,
    writing: Format,
}

/// Who waits for a call to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Awaited {
    /// Its shard, which applies nothing meanwhile.
    ByShard,
    /// Its caller alone: it runs on a copy of the shard's state, or away from
    /// its shards.
    ByCaller,
}

impl<'body> Body<'body> {
    /// The body `bytes`, of `digest`, run within `allowance`.
    #[must_use]
    pub const fn new(digest: Digest, bytes: &'body [u8], allowance: Allowance) -> Self {
        Self {
            digest,
            bytes,
            allowance,
            awaited: Awaited::ByShard,
            writing: Format::FIRST,
        }
    }

    /// The same, `awaited` so.
    #[must_use]
    pub const fn awaited_so(self, awaited: Awaited) -> Self {
        Self { awaited, ..self }
    }

    /// The same, of an app that writes its data in the format `writing`.
    #[must_use]
    pub const fn writing_in(self, writing: Format) -> Self {
        Self { writing, ..self }
    }

    /// The format that its app writes data in.
    #[must_use]
    pub const fn writing(&self) -> Format {
        self.writing
    }

    /// Who waits for its call to end.
    #[must_use]
    pub const fn awaited(&self) -> Awaited {
        self.awaited
    }

    /// How many instructions it may run: one that runs out fails.
    #[must_use]
    pub const fn fuel(&self) -> Fuel {
        self.allowance.fuel()
    }

    /// How much memory it may hold: one that asks for more is refused it.
    #[must_use]
    pub const fn heap(&self) -> Heap {
        self.allowance.heap()
    }

    /// How large the bodies of its requests and responses may be.
    #[must_use]
    pub const fn bodies(&self) -> Bodies {
        self.allowance.bodies()
    }

    /// Its digest.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'body [u8] {
        self.bytes
    }
}

/// What a shard keeps that a call runs with: the body of the version
/// it runs, if the shard has it, and what it may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    body: Option<Arc<[u8]>>,
    allowance: Allowance,
    /// The version of the app a call of an app runs.
    release: Option<Release>,
    /// What it may do in the graph, if anything.
    graph: Option<Access>,
    awaited: Awaited,
    /// Where what an app's HTTP handler answers is noted, if anywhere.
    noting: Option<Noting>,
    /// The index of the shard to search.
    index: Searched,
}

impl Kept {
    /// What the call may do in the graph, if anything.
    pub(crate) const fn granted(&self) -> Option<Access> {
        self.graph
    }

    /// Whether a call comes to the same with `other`: of a body both hold,
    /// that is looked at by where it lies, as it may be megabytes.
    pub(crate) fn is(&self, other: &Self) -> bool {
        let same_body = match (&self.body, &other.body) {
            (Some(one), Some(another)) => Arc::ptr_eq(one, another),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        let rest = |kept: &Self| (kept.allowance, kept.release, kept.graph, kept.awaited);
        same_body && rest(self) == rest(other) && self.index == other.index
    }

    /// `body`, run within `allowance`.
    #[must_use]
    pub const fn new(body: Option<Arc<[u8]>>, allowance: Allowance) -> Self {
        Self {
            body,
            allowance,
            release: None,
            graph: None,
            awaited: Awaited::ByShard,
            noting: None,
            index: Searched::NONE,
        }
    }

    /// The same, for a call that may reach the graph as `access` says.
    ///
    /// Whoever runs a call of an app away from its shards does not hold the
    /// app's grants, and lets it do all: each shard judges what it did
    /// before it prepares its part.
    #[must_use]
    pub fn reaching(self, access: Option<Access>) -> Self {
        Self {
            graph: access,
            ..self
        }
    }

    /// What a call of an app runs with: `body`, that of the version `release`
    /// of the app, if it is to be had, run within `allowance`. A
    /// transaction across shards runs a call ahead with the body this
    /// process keeps or fetches ([`module`](crate::module)).
    #[must_use]
    pub fn installed(
        body: Option<Arc<[u8]>>,
        allowance: Allowance,
        release: impl Into<Release>,
    ) -> Self {
        Self {
            release: Some(release.into()),
            ..Self::new(body, allowance)
        }
    }

    /// The same, for a call of an app whose answers are noted by `noting`.
    #[must_use]
    pub(crate) fn noted(self, noting: Noting) -> Self {
        Self {
            noting: Some(noting),
            ..self
        }
    }

    /// Notes, where the app's answers are noted, that its handler answered
    /// `asked` within `took` as `answered` says: with what, and having
    /// printed what.
    pub(super) fn note(
        &self,
        asked: journal::Asked<'_>,
        took: Duration,
        answered: (&mut Result<Response, Vec<u8>>, &str),
    ) {
        if let Some(noting) = &self.noting {
            noting.note(asked, took, answered);
        }
    }

    /// The same, for a call that its caller alone waits for.
    #[must_use]
    pub fn aside(self) -> Self {
        Self {
            awaited: Awaited::ByCaller,
            ..self
        }
    }

    /// The same, for a call of `access` that its caller alone waits for and
    /// that goes through no log when it only reads: it may then burn
    /// [`Allowance::read_fuel`].
    #[must_use]
    pub fn answering(self, access: Access) -> Self {
        let allowance = match access {
            Access::Read => self.allowance.burning(self.allowance.read_fuel().fuel()),
            Access::Write => self.allowance,
        };
        Self { allowance, ..self }.aside()
    }

    /// The same, for a call that its caller alone waits for: one that only
    /// reads may search `index`, which this node keeps of the shard.
    #[must_use]
    pub fn searching(self, index: Searched) -> Self {
        Self { index, ..self }
    }

    /// `session`, with all that a call of `access` may reach beside its keys.
    /// One that only reads changes nothing in `graph`, whatever the app may
    /// do there. One that may write searches no index: it runs again as the
    /// shard applies it, where there is none.
    pub(super) fn open<'held, H: Holding + ?Sized>(
        &'held self,
        session: Session<'held, H>,
        graph: &'held mut (dyn Graphing + Send + 'held),
        access: Access,
    ) -> Session<'held, H> {
        let (granted, index) = match access {
            Access::Read => (self.graph.map(|_granted| Access::Read), &self.index),
            Access::Write => (self.graph, &Searched::NONE),
        };
        session.beside(graph, granted, index)
    }

    /// The body that a call which carries none runs.
    pub(super) fn script(&self) -> Result<&[u8], Abort> {
        self.body().ok_or(Abort::Unscripted)
    }

    /// What a call of an app runs, if it is one's and its body is kept.
    #[must_use]
    pub fn running(&self) -> Option<Body<'_>> {
        Some(self.body_of(self.digest()?, self.body()?))
    }

    /// The body `bytes`, of `digest`, as a call that has this runs it.
    pub(super) fn body_of<'body>(&self, digest: Digest, bytes: &'body [u8]) -> Body<'body> {
        let writing = self.release.map_or(Format::FIRST, Release::writing);
        Body::new(digest, bytes, self.allowance)
            .awaited_so(self.awaited)
            .writing_in(writing)
    }

    /// The body, if kept.
    #[must_use]
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// The digest of the version of the app a call of an app runs, if it
    /// is one's.
    #[must_use]
    pub fn digest(&self) -> Option<Digest> {
        self.release.map(Release::digest)
    }

    /// The version of the app a call of an app runs, if it is one's, with the
    /// format that it writes.
    #[must_use]
    pub const fn release(&self) -> Option<Release> {
        self.release
    }

    /// What the call may use.
    #[must_use]
    pub const fn allowance(&self) -> Allowance {
        self.allowance
    }
}
