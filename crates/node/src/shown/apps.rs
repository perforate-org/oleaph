//! The apps of a space, as a node's replica of the meta shard knows them.

use std::collections::BTreeMap;

use oleaph_changes::{Author, Entry, History};
use oleaph_jobs::{Origin, Publisher};
use oleaph_meta::{Enrolment, Publishers, Registry, Rollout};
use oleaph_net::Replica;
use oleaph_shard::SpaceId;
use oleaph_storage::{Digest, Edition};
use serde::Serialize;

use super::steering::{Failed, Way};

/// The apps of a space, by name.
pub(super) type Apps = BTreeMap<String, App>;

/// An app of a space.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct App {
    /// The version that runs: none while no publisher put one yet.
    live: Option<String>,
    /// Those that ran before it and are kept, the newest first.
    before: Vec<String>,
    /// Those that are kept to be tried.
    tried: Vec<String>,
    /// How far the version is that some people get before everybody does, if
    /// one is on its way. It is none of the others.
    rollout: Option<Way>,
    publishers: Vec<Jobs>,
    /// The changes of its versions, the newest first.
    history: Vec<Changed>,
}

/// The CI jobs that may put its versions.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Jobs {
    id: String,
    #[serde(flatten)]
    publisher: Publisher,
    bucket: Option<String>,
}

/// A change of an app's versions.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Changed {
    /// When, in milliseconds since the Unix epoch.
    at: u64,
    /// What was done with the version, as [`Change`](oleaph_changes::Change) is
    /// spelled.
    change: String,
    version: String,
    by: By,
}

/// Who made a change.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind")]
enum By {
    Operator,
    Controller {
        principal: String,
    },
    Publisher {
        id: String,
        #[serde(flatten)]
        origin: Origin,
    },
    /// Nobody: a version on its way moved by itself, when so many were failed.
    Rollout {
        failed: Failed,
    },
}

impl Jobs {
    fn of(id: String, enrolment: &Enrolment) -> Self {
        Self {
            id,
            publisher: enrolment.publisher().clone(),
            bucket: enrolment.bucket().map(ToString::to_string),
        }
    }
}

impl From<&Entry> for Changed {
    fn from(entry: &Entry) -> Self {
        Self {
            at: entry.at().saturating_mul(1000),
            change: entry.change().to_string(),
            version: entry.version().to_string(),
            by: match entry.by() {
                Author::Controller(principal) => By::Controller {
                    principal: principal.to_string(),
                },
                Author::Publisher(id, origin) => By::Publisher {
                    id: id.to_string(),
                    origin: origin.clone(),
                },
                Author::Rollout(tally) => By::Rollout {
                    failed: (*tally).into(),
                },
                Author::Operator | _ => By::Operator,
            },
        }
    }
}

/// The apps of `space`, as `meta`, a replica of the meta shard, knows them, if
/// it knows the space.
pub(super) fn seen(meta: &Replica, space: u64) -> Option<Apps> {
    let space = SpaceId::new(space.try_into().ok()?);
    meta.read_local(|state| {
        let registry = Registry::read(state.kv()).ok()?;
        let mut spaces = registry.spaces();
        let _known = spaces.find(|(_, named)| named.id() == space)?;
        let named = |versions: &[Digest]| {
            let each = versions.iter().map(|digest| Edition::of(*digest));
            each.map(|version| version.to_string()).collect()
        };
        let mut apps = Apps::new();
        for (name, editions) in registry.apps(space) {
            let app = apps.entry(name.to_string()).or_default();
            app.live = Some(Edition::of(editions.live()).to_string());
            app.before = named(editions.before());
            app.tried = named(editions.tried());
            let rollout = Rollout::read(state.kv(), (space, name), editions).ok()?;
            app.rollout = rollout.as_ref().map(Way::from);
            app.history = told(&oleaph_meta::history(state.kv(), space, name).ok()?);
        }
        for (id, enrolment) in Publishers::read(state.kv(), space).ok()?.iter() {
            let app = apps.entry(enrolment.app().to_string()).or_default();
            app.publishers.push(Jobs::of(id.to_string(), enrolment));
        }
        Some(apps)
    })
}

/// Each change that `history` tells.
fn told(history: &History) -> Vec<Changed> {
    history.iter().map(Changed::from).collect()
}
