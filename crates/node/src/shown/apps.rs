//! The apps of a space, as a node's replica of the meta shard knows them.

use std::collections::BTreeMap;

use oleaph_jobs::{Origin, Publisher};
use oleaph_meta::{Author, Change, Enrolment, Entry, History, Publishers, Registry};
use oleaph_net::Inbox;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Digest, Edition};
use serde::Serialize;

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
    change: &'static str,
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
            change: match entry.change() {
                Change::Live => "live",
                Change::Tried => "tried",
                Change::Switched | _ => "switched",
            },
            version: entry.version().to_string(),
            by: match entry.by() {
                Author::Controller(principal) => By::Controller {
                    principal: principal.to_string(),
                },
                Author::Publisher(id, origin) => By::Publisher {
                    id: id.to_string(),
                    origin: origin.clone(),
                },
                Author::Operator | _ => By::Operator,
            },
        }
    }
}

/// The apps of `space` that the replica of the meta shard that `inbox` reaches
/// knows, if there is one that knows the space.
pub(super) fn seen(inbox: &Inbox, space: u64) -> Option<Apps> {
    let space = SpaceId::new(space.try_into().ok()?);
    let meta = inbox.replica(ShardId::META)?;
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
            app.history = told(&History::read(state.kv(), space, name).ok()?);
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
