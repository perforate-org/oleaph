//! A CI job that puts versions of an app, as a publisher of it.

use std::net::IpAddr;
use std::str::FromStr;
use std::{fmt, io};

use hyper::Uri;
use oleaph_jobs::{PublisherId, Right};
use oleaph_meta::SpaceName;
use oleaph_publish::{Courier, Line, Wanted};
use oleaph_rollout::Plan;
use oleaph_storage::{AppName, Edition};

/// Where a node answers that a token may be sent to: a server on the same
/// machine alone may do without TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(String);

/// The text is no [`Origin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not https://<host>, without a path")]
#[non_exhaustive]
pub struct Unsafe;

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Origin {
    type Err = Unsafe;

    fn from_str(text: &str) -> Result<Self, Unsafe> {
        let uri: Uri = text.parse().map_err(|_| Unsafe)?;
        let host = uri.host().ok_or(Unsafe)?.trim_matches(['[', ']']);
        let here = host == "localhost" || host.parse().is_ok_and(|ip: IpAddr| ip.is_loopback());
        let safe = uri.scheme_str() == Some("https") || (here && uri.scheme_str() == Some("http"));
        let bare = matches!(uri.path(), "" | "/") && uri.query().is_none();
        if safe && bare {
            Ok(Self(text.trim_end_matches('/').to_owned()))
        } else {
            Err(Unsafe)
        }
    }
}

/// A CI job that puts versions of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    node: Origin,
    space: SpaceName,
    publisher: PublisherId,
    doing: Doing,
    right: Right,
    plan: Option<Plan>,
}

/// What a job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Doing {
    /// It does what it has the right to.
    Putting,
    /// It tells the audience of the token that the next job is to have, which
    /// does that.
    Telling,
}

impl Job {
    /// One that asks `node` as a publisher of a space for what `right` says, and
    /// is `doing` this about it.
    #[must_use]
    pub fn new(
        node: Origin,
        (space, publisher): (SpaceName, PublisherId),
        (doing, right): (Doing, Right),
    ) -> Self {
        Self {
            node,
            space,
            publisher,
            doing,
            right,
            plan: None,
        }
    }

    /// The same, that has a version which goes live do so by `plan`, if there
    /// is one.
    #[must_use]
    pub(super) fn by(self, plan: Option<Plan>) -> Self {
        let plan = plan.filter(|_| self.right == Right::Live);
        Self { plan, ..self }
    }

    /// What carries the version to the node that it asks, and the space that
    /// it is for.
    ///
    /// # Errors
    ///
    /// When there is nothing to ask the node with.
    pub fn courier(&self) -> io::Result<(Courier<impl Line + use<>>, &SpaceName)> {
        let courier = Courier::new(&self.node.0, &self.space, self.publisher)?;
        Ok((courier, &self.space))
    }

    /// What it does.
    #[must_use]
    pub const fn doing(&self) -> Doing {
        self.doing
    }

    /// What it asks the node for.
    #[must_use]
    pub const fn right(&self) -> Right {
        self.right
    }

    /// How it wants its version put.
    #[must_use]
    pub fn wanted(&self) -> Wanted {
        self.plan
            .clone()
            .map_or_else(|| self.right.into(), Wanted::by)
    }

    /// What is said once the space runs the version `edition` of `app`, if
    /// some people get it first.
    #[must_use]
    pub fn began(&self, edition: Edition, app: &AppName) -> Option<String> {
        let (space, plan) = (&self.space, self.plan.as_ref()?);
        Some(format!(
            "ok: {space}'s shards run version {edition} of {app} by {plan}"
        ))
    }
}
