//! What the shards of Byzantine fault tolerant spaces told lately of their
//! apps: how each meets the web, and which version some people get before
//! everybody does.
//!
//! Every HTTP request for an app asks this first, and asking its shards
//! costs a round through the network. So a node asks once, and then again
//! now and then for as long as requests for the app come.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use oleaph_shard::SpaceId;
use oleaph_storage::{Deadline, Shown};

/// How long what the shards told stands, if they do not answer again.
const STANDS: Duration = Duration::from_secs(5);

/// How long after the last request for an app its shards are asked about
/// it.
const KEPT: Duration = Duration::from_secs(60);

/// An app of a space, or a version of one kept beside that it runs.
pub(super) type Named = (SpaceId, Shown);

/// What was told, by app.
#[derive(Debug)]
pub(super) struct Lately<T>(Mutex<BTreeMap<Named, Told<T>>>);

/// What the shards of an app told of it.
#[derive(Debug, Clone)]
struct Told<T> {
    what: T,
    /// When they were asked.
    at: Deadline,
    /// When a request last wanted to know.
    wanted: Deadline,
}

impl<T> Default for Lately<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Lately<T> {
    /// What was told of `app`, for a request at `now`, if its shards told of
    /// it lately.
    pub(super) fn get(&self, app: &Named, now: Deadline) -> Option<T> {
        let told = {
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            all.get_mut(app).map(|told| {
                told.wanted = now;
                told.clone()
            })
        }?;
        (now.since(told.at) < STANDS).then_some(told.what)
    }

    /// Notes that the shards of `app`, asked at `now`, told `what`.
    pub(super) fn tell(&self, app: Named, what: T, now: Deadline) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let wanted = all.get(&app).map_or(now, |told| told.wanted);
        let _before = all.insert(
            app,
            Told {
                what,
                at: now,
                wanted,
            },
        );
    }

    /// The apps requests wanted to know of lately, as of `now`. The others
    /// are forgotten.
    pub(super) fn wanted(&self, now: Deadline) -> Vec<Named> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, told| now.since(told.wanted) < KEPT);
        all.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::Faced;
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Bodies, Deadline, Face};

    use super::{KEPT, Lately, Named, STANDS};

    /// When each test starts.
    const START: Deadline = Deadline::from_millis(1_000);

    fn faced(face: Face) -> Faced {
        Faced::new(face, Bodies::DEFAULT)
    }

    fn app(name: &str) -> Named {
        (SpaceId::new(3), name.parse().expect("a name"))
    }

    #[test]
    fn a_face_stands_a_while_after_the_shards_told_of_it() {
        let faces = Lately::default();
        let start = START;
        assert_eq!(faces.get(&app("bank"), start), None, "untold");
        faces.tell(app("bank"), faced(Face::Handler), start);
        let last = START.after(STANDS).before();
        assert_eq!(faces.get(&app("bank"), last), Some(faced(Face::Handler)));
        assert_eq!(faces.get(&app("shop"), start), None, "another app's");
        assert_eq!(
            faces.get(&app("bank"), START.after(STANDS)),
            None,
            "too old"
        );
        faces.tell(app("bank"), faced(Face::Procedures), START.after(STANDS));
        let again = faces.get(&app("bank"), START.after(STANDS).after(STANDS).before());
        assert_eq!(again, Some(faced(Face::Procedures)), "told again");
    }

    #[test]
    fn an_app_is_asked_about_while_requests_for_it_come() {
        let faces = Lately::default();
        let start = START;
        faces.tell(app("bank"), faced(Face::Handler), start);
        faces.tell(app("shop"), faced(Face::Handler), start);
        let later = START.after(KEPT).before();
        assert_eq!(faces.wanted(later), [app("bank"), app("shop")]);
        let _face = faces.get(&app("shop"), later);
        // To be told of again is not to be wanted.
        faces.tell(app("bank"), faced(Face::Handler), later);
        assert_eq!(faces.wanted(START.after(KEPT)), [app("shop")]);
        assert_eq!(faces.get(&app("bank"), later), None, "forgotten");
    }
}
