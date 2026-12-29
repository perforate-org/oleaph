//! The names a server is there for.

use std::fmt;
use std::sync::Arc;

use super::Domains;
use super::domains::domain;
use crate::Apps;

/// The names at which a server serves `A`: those of its [`Hosting`], at whose
/// base it answers for all spaces, and the domains of apps' own.
///
/// [`Hosting`]: crate::Hosting
pub struct Names<A> {
    apps: Arc<A>,
    domains: Domains,
}

impl<A> fmt::Debug for Names<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Names")
            .field("domains", &self.domains)
            .finish_non_exhaustive()
    }
}

impl<A: Apps> Names<A> {
    /// Those of `apps`.
    #[must_use]
    pub fn of(apps: Arc<A>) -> Self {
        Self {
            apps,
            domains: Domains::default(),
        }
    }

    /// Whether `name`, in lowercase, is one of them now: a space keeps the
    /// version of an app whose own it is.
    pub async fn is_served(&self, name: &str) -> bool {
        let Some(hosting) = self.apps.hosting() else {
            return false;
        };
        let Some((space, shown)) = hosting.site(name) else {
            return match domain(name, hosting) {
                Some(domain) => self.domains.site(&self.apps, domain).await.is_some(),
                None => hosting.is_base(name),
            };
        };
        let Some(space) = self.apps.space(&space).await else {
            return false;
        };
        let standing = self.apps.standing((space, None), &shown, Vec::new()).await;
        standing.is_ok()
    }
}
