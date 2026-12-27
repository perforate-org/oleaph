//! How often each app's pages were served as kept, and how often drawn.

use std::collections::BTreeMap;

use oleaph_shard::NamespaceId;
use oleaph_storage::AppName;
use parking_lot::Mutex;

use super::slot::Served;

/// How the requests for the pages of each app were answered here, since the
/// process began: only those that a page kept may answer count, `GET`s that
/// do not say who asks.
#[derive(Debug, Default)]
pub struct Views(Mutex<BTreeMap<(NamespaceId, AppName), Viewed>>);

impl Views {
    /// Notes that a request for a page of `app` on `namespace` was `served`
    /// so, or had what the app answered pass by.
    pub(super) fn note(&self, (namespace, app): (NamespaceId, &AppName), served: Option<Served>) {
        let of = (namespace, app.clone());
        self.0.lock().entry(of).or_default().note(served);
    }

    /// How those for the pages of every app were, by namespace.
    #[must_use]
    pub fn all(&self) -> Vec<(NamespaceId, AppName, Viewed)> {
        let views = self.0.lock().clone().into_iter();
        views
            .map(|((namespace, app), viewed)| (namespace, app, viewed))
            .collect()
    }

    /// How those for the pages of `app` on `namespace` were.
    #[must_use]
    pub fn of(&self, namespace: NamespaceId, app: &AppName) -> Viewed {
        let of = (namespace, app.clone());
        self.0.lock().get(&of).copied().unwrap_or_default()
    }
}

/// How the requests for the pages of one app were answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Viewed {
    kept: u64,
    stale: u64,
    drawn: u64,
}

impl Viewed {
    const fn note(&mut self, served: Option<Served>) {
        let count = match served {
            Some(Served::Hit) => &mut self.kept,
            Some(Served::Stale) => &mut self.stale,
            Some(Served::Renewed | Served::First | Served::Own) | None => &mut self.drawn,
        };
        *count = count.saturating_add(1);
    }

    /// How many a page kept answered, which was as new as any.
    #[must_use]
    pub const fn kept(&self) -> u64 {
        self.kept
    }

    /// How many a page kept answered that was out of date, while another was
    /// drawn or because none could be.
    #[must_use]
    pub const fn stale(&self) -> u64 {
        self.stale
    }

    /// How many had the app draw the page first.
    #[must_use]
    pub const fn drawn(&self) -> u64 {
        self.drawn
    }
}

#[cfg(test)]
mod tests {
    use super::{NamespaceId, Served, Viewed, Views};

    #[test]
    fn requests_count_for_their_app_by_how_they_were_answered() {
        let views = Views::default();
        let (shop, cart) = ("shop".parse().unwrap(), "cart".parse().unwrap());
        let one = NamespaceId::new(1);
        for served in [
            Some(Served::Hit),
            Some(Served::Hit),
            Some(Served::Hit),
            Some(Served::Stale),
            Some(Served::Stale),
            Some(Served::Renewed),
            Some(Served::Own),
            None,
            None,
        ] {
            views.note((one, &shop), served);
        }
        views.note((one, &cart), None);
        let viewed = views.of(one, &shop);
        assert_eq!(
            (viewed.kept(), viewed.stale(), viewed.drawn()),
            (3, 2, 4),
            "of the shop"
        );
        assert_eq!(views.of(one, &cart).drawn(), 1, "of the cart");
        let all = views.all();
        let named = all.iter().map(|(_, app, seen)| (app, seen.drawn()));
        assert_eq!(
            named.collect::<Vec<_>>(),
            [(&cart, 1), (&shop, 4)],
            "of all"
        );
        let two = NamespaceId::new(2);
        assert_eq!(views.of(two, &shop), Viewed::default(), "of another");
    }
}
