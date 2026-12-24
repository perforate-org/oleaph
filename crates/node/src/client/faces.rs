//! How the apps of Byzantine fault tolerant namespaces meet the web, as
//! their shards told lately.
//!
//! Every HTTP request for an app asks this first, and asking its shards
//! costs a round through the network. So a node asks once, and then again
//! now and then for as long as requests for the app come.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use oleaph_shard::NamespaceId;
use oleaph_storage::{AppName, Deadline, Face};

/// How long what the shards told stands, if they do not answer again,
/// in milliseconds.
const STANDS: u64 = 5_000;

/// How long after the last request for an app its shards are asked about
/// it, in milliseconds.
const KEPT: u64 = 60_000;

/// An app of a namespace.
pub(super) type Named = (NamespaceId, AppName);

/// The faces told, by app.
#[derive(Debug, Default)]
pub(super) struct Faces(Mutex<BTreeMap<Named, Told>>);

/// What the shards of an app told of it.
#[derive(Debug, Clone, Copy)]
struct Told {
    face: Face,
    /// When they were asked.
    at: Deadline,
    /// When a request last wanted to know.
    wanted: Deadline,
}

/// How long before `now` the moment `then` was, in milliseconds.
const fn since(then: Deadline, now: Deadline) -> u64 {
    now.millis().saturating_sub(then.millis())
}

impl Faces {
    /// The face of `app`, for a request at `now`, if its shards told of it
    /// lately.
    pub(super) fn get(&self, app: &Named, now: Deadline) -> Option<Face> {
        let told = {
            let mut faces = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            faces.get_mut(app).map(|told| {
                told.wanted = now;
                *told
            })
        }?;
        (since(told.at, now) < STANDS).then_some(told.face)
    }

    /// Notes that the shards of `app`, asked at `now`, told of `face`.
    pub(super) fn tell(&self, app: Named, face: Face, now: Deadline) {
        let mut faces = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let wanted = faces.get(&app).map_or(now, |told| told.wanted);
        let told = Told {
            face,
            at: now,
            wanted,
        };
        let _before = faces.insert(app, told);
    }

    /// The apps requests wanted to know of lately, as of `now`. The others
    /// are forgotten.
    pub(super) fn wanted(&self, now: Deadline) -> Vec<Named> {
        let mut faces = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        faces.retain(|_, told| since(told.wanted, now) < KEPT);
        faces.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::NamespaceId;
    use oleaph_storage::{Deadline, Face};

    use super::{Faces, KEPT, Named, STANDS};

    /// When each test starts, in milliseconds.
    const START: u64 = 1_000;

    const fn after(millis: u64) -> Deadline {
        Deadline::new(START.saturating_add(millis))
    }

    fn app(name: &str) -> Named {
        (NamespaceId::new(3), name.parse().expect("a name"))
    }

    #[test]
    fn a_face_stands_a_while_after_the_shards_told_of_it() {
        let faces = Faces::default();
        let start = after(0);
        assert_eq!(faces.get(&app("bank"), start), None, "untold");
        faces.tell(app("bank"), Face::Handler, start);
        let last = after(STANDS - 1);
        assert_eq!(faces.get(&app("bank"), last), Some(Face::Handler));
        assert_eq!(faces.get(&app("shop"), start), None, "another app's");
        assert_eq!(faces.get(&app("bank"), after(STANDS)), None, "too old");
        faces.tell(app("bank"), Face::Procedures, after(STANDS));
        let again = faces.get(&app("bank"), after(2 * STANDS - 1));
        assert_eq!(again, Some(Face::Procedures), "told again");
    }

    #[test]
    fn an_app_is_asked_about_while_requests_for_it_come() {
        let faces = Faces::default();
        let start = after(0);
        faces.tell(app("bank"), Face::Handler, start);
        faces.tell(app("shop"), Face::Handler, start);
        let later = after(KEPT - 1);
        assert_eq!(faces.wanted(later), [app("bank"), app("shop")]);
        let _face = faces.get(&app("shop"), later);
        // To be told of again is not to be wanted.
        faces.tell(app("bank"), Face::Handler, later);
        assert_eq!(faces.wanted(after(KEPT)), [app("shop")]);
        assert_eq!(faces.get(&app("bank"), later), None, "forgotten");
    }
}
