//! The apps of a space, as a node's replica of the meta shard knows them, or
//! its replicas of the shards of a Byzantine fault tolerant space.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_changes::{Author, Entry, History};
use oleaph_consensus::Replicated as _;
use oleaph_jobs::{Origin, Publisher, PublisherId};
use oleaph_meta::{Assurance, Publishers, Registry, Rollout};
use oleaph_net::{BftReplica, Replica};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, BucketName, Digest, Edition, Editions};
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
    /// Nobody: enough members of the shard found this of a version on its way,
    /// as [`Verdict`](oleaph_changes::Verdict) is spelled.
    Committee {
        found: String,
    },
}

impl App {
    /// Has it tell of the versions `editions` and what became of them.
    fn put(&mut self, editions: &Editions, history: &History) {
        let named = |versions: &[Digest]| {
            let each = versions.iter().map(|digest| Edition::of(*digest));
            each.map(|version| version.to_string()).collect()
        };
        self.live = Some(Edition::of(editions.live()).to_string());
        self.before = named(editions.before());
        self.tried = named(editions.tried());
        self.history = history.iter().map(Changed::from).collect();
    }

    /// Has it tell of `publisher`, known as `id`, whose files go to `bucket`.
    fn add(&mut self, id: PublisherId, publisher: &Publisher, bucket: Option<&BucketName>) {
        self.publishers.push(Jobs {
            id: id.to_string(),
            publisher: publisher.clone(),
            bucket: bucket.map(ToString::to_string),
        });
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
                Author::Committee(verdict) => By::Committee {
                    found: verdict.to_string(),
                },
                Author::Operator | _ => By::Operator,
            },
        }
    }
}

/// The apps of `space`, as `meta`, a replica of the meta shard, knows them, if
/// it knows the space and keeps its apps.
pub(super) fn seen(meta: &Replica, space: SpaceId) -> Option<Apps> {
    meta.read_local(|state| {
        let registry = Registry::read(state.kv()).ok()?;
        let mut spaces = registry.spaces();
        let (_, known) = spaces.find(|(_, named)| named.id() == space)?;
        if known.assurance() == Assurance::Bft {
            return None;
        }
        let mut apps = Apps::new();
        for (name, editions) in registry.apps(space) {
            let history = oleaph_meta::history(state.kv(), space, name).ok()?;
            let app = apps.entry(name.to_string()).or_default();
            let rollout = Rollout::read(state.kv(), (space, name), editions).ok()?;
            app.rollout = rollout.as_ref().map(Way::from);
            app.put(editions, &history);
        }
        for (id, enrolment) in Publishers::read(state.kv(), space).ok()?.iter() {
            let app = apps.entry(enrolment.app().to_string()).or_default();
            app.add(id, enrolment.publisher(), enrolment.bucket());
        }
        Some(apps)
    })
}

/// The apps of the Byzantine fault tolerant space of whose shards the node holds
/// `replicas`, if it holds any: each app as the shard has it whose live version
/// changed the most.
pub(super) fn held(replicas: &[Arc<BftReplica>]) -> Option<Apps> {
    let mut told = Vec::new();
    for replica in replicas {
        let apps = of_shard(replica)?.into_iter();
        told.extend(apps.map(|(name, app)| (replica.turn(&name), name, app)));
    }
    (!replicas.is_empty()).then(|| newest(told))
}

/// Of the apps that the shards of a space told, each as the shard has it whose
/// live version changed the most, by the number that comes with it.
fn newest(told: Vec<(u64, AppName, App)>) -> Apps {
    let mut turned: BTreeMap<AppName, (u64, App)> = BTreeMap::new();
    for (turn, name, app) in told {
        let known = turned.remove(&name).into_iter();
        let newest = known.chain([(turn, app)]).max_by_key(|(turn, _)| *turn);
        turned.extend(newest.map(|newest| (name, newest)));
    }
    let apps = turned.into_iter();
    apps.map(|(name, (_, app))| (name.to_string(), app))
        .collect()
}

/// The apps of the shard of `replica`, if they can be read.
fn of_shard(replica: &BftReplica) -> Option<BTreeMap<AppName, App>> {
    let kept: Vec<(AppName, Editions)> = replica
        .read(|state| {
            let apps = state.kv().apps();
            apps.map(|(name, kept)| (name.clone(), kept.clone()))
                .collect()
        })
        .now_or_never()?
        .ok()?;
    let mut apps: BTreeMap<AppName, App> = BTreeMap::new();
    for (name, editions) in kept {
        let history = replica.history((None, &name)).unwrap_or_default();
        apps.entry(name).or_default().put(&editions, &history);
    }
    for (id, enrolled) in replica.publishers().iter() {
        let app = apps.entry(enrolled.app().clone()).or_default();
        app.add(id, enrolled.publisher(), enrolled.bucket());
    }
    Some(apps)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{App, Changed, newest};

    #[test]
    fn an_app_is_told_of_as_the_shard_has_it_that_went_on_the_most() {
        let told = |turn, name: &str, live: &str| {
            let app = App {
                live: Some(live.to_owned()),
                ..App::default()
            };
            (turn, name.parse().unwrap(), app)
        };
        let apps = newest(vec![
            told(1, "shop", "first"),
            told(3, "shop", "third"),
            told(2, "shop", "second"),
            told(0, "blog", "only"),
        ]);
        let lives = apps.into_iter().map(|(name, app)| (name, app.live));
        let expected = [("blog", "only"), ("shop", "third")];
        let expected = expected.map(|(name, live)| (name.to_owned(), Some(live.to_owned())));
        assert!(lives.eq(expected));
    }

    #[test]
    fn what_a_committee_found_is_told_as_nobodys_doing() {
        let entry = "2 stopped 3fa85f64a1b2 committee failing".parse().unwrap();
        let told = serde_json::to_value(Changed::from(&entry)).unwrap();
        let by = json!({ "kind": "committee", "found": "failing" });
        let whole = json!({ "at": 2000, "change": "stopped", "version": "3fa85f64a1b2", "by": by });
        assert_eq!(told, whole);
    }
}
