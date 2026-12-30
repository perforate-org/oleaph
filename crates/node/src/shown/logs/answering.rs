//! What a node answers those who ask what the apps that ran on it logged: its
//! cluster's nodes, and the controllers of the apps' spaces.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::SystemTime;

use oleaph_consensus::Replicated as _;
use oleaph_crypto::{Chain, Principal, Trust, VerifyingKey};
use oleaph_logs::{Found, Logs, Owner, Query};
use oleaph_meta::{Controlling, Outside, SpaceName};
use oleaph_net::{Asker, Inbox, Logging, Quic, Replicas};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Deadline};

use crate::client::watch::question::{Of, Question, Told};

/// The most calls told of at once.
const MOST: usize = 10_000;
/// About how many bytes of them are told at once.
const MOST_BYTES: u64 = 16_777_216;

/// What answers for the logs of a node.
#[derive(Debug)]
pub struct Answering {
    /// Whoever holds them closes them, whatever is asked.
    logs: Weak<Logs>,
    /// What the node knows its cluster by, whose meta shard tells who
    /// controls a CFT space.
    inbox: Inbox,
    quic: Quic,
    /// Its replicas of BFT shards, whose terms tell who controls them.
    committees: Replicas,
}

impl Answering {
    /// What answers for `logs`, those of a node that reaches others through
    /// `quic` and holds the replicas that `inbox` reaches, and `committees`.
    #[must_use]
    pub fn new(logs: &Arc<Logs>, (inbox, quic): (Inbox, Quic), committees: Replicas) -> Self {
        Self {
            logs: Arc::downgrade(logs),
            inbox,
            quic,
            committees,
        }
    }

    /// What `asker` is told who asked `question`.
    async fn tell(&self, asker: Asker, question: &[u8]) -> Told {
        let question = match Question::decode(question) {
            Ok(question) => question,
            Err(error) => return Told::Failed(error.to_string()),
        };
        let (space, of, query) = question.into_parts();
        match self.lets(asker, (space, &of)).await {
            Ok(Standing::Controller) => {}
            Ok(Standing::Stranger) => return Told::Barred,
            Err(why) => return Told::Failed(why),
        }
        let Some(logs) = self.logs.upgrade() else {
            return Told::Failed("the node stops".to_owned());
        };
        let query = query.at_most(MOST);
        let found = tokio::task::spawn_blocking(move || find(&logs, (space, of), &query)).await;
        match found {
            Ok(Ok(found)) => Told::Found(found),
            Ok(Err(error)) => Told::Failed(error.to_string()),
            Err(error) => Told::Failed(error.to_string()),
        }
    }

    /// What `asker` is to `space`, the logs `of` whose apps it asks for.
    async fn lets(&self, asker: Asker, (space, of): (SpaceId, &Of)) -> Result<Standing, String> {
        let (key, chain) = match asker {
            Asker::Node => return Ok(Standing::Controller),
            Asker::Client(key, chain) => (key, chain),
            _ => return Ok(Standing::Stranger),
        };
        let Of::App(name, _) = of else {
            return Ok(Standing::Stranger);
        };
        match self.chartered(space, chain.as_deref()) {
            Some(standing) => Ok(standing),
            None => self.recorded(&key, (space, name)).await,
        }
    }

    /// What whoever `chain` speaks for is to `space`, by the terms of the
    /// replica of a BFT shard of it, if the node holds one.
    fn chartered(&self, space: SpaceId, chain: Option<&Chain>) -> Option<Standing> {
        let replicas = self.committees.all();
        let mut held = replicas
            .values()
            .filter(|replica| replica.shard().space() == space)
            .peekable();
        let _held = held.peek()?;
        let Some(sender) = chain.and_then(speaking) else {
            return Some(Standing::Stranger);
        };
        let controls = held.any(|replica| replica.terms().controls(sender));
        Some(if controls {
            Standing::Controller
        } else {
            Standing::Stranger
        })
    }

    /// What the holder of `key` is to the CFT space with this id and name, as
    /// the meta shard records it.
    async fn recorded(
        &self,
        key: &VerifyingKey,
        (space, name): (SpaceId, &SpaceName),
    ) -> Result<Standing, String> {
        let nodes = self.inbox.memberships().nodes();
        let meta = Outside::new(&nodes, &self.quic);
        match meta.controllers(name.clone()).await {
            Ok(Controlling::Controlled(found, controllers))
                if found.id() == space && controllers.lists(key) =>
            {
                Ok(Standing::Controller)
            }
            Ok(_) => Ok(Standing::Stranger),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// What `logs` has of what `query` asks for of the logs `of` apps of `space`.
fn find(
    logs: &Logs,
    (space, of): (SpaceId, Of),
    query: &Query,
) -> io::Result<Vec<(AppName, Found)>> {
    let space = u64::from(space.get());
    let logged = || -> io::Result<Vec<AppName>> {
        let owners = logs.owners()?.into_iter();
        let here = owners.filter(|owner| owner.space() == space);
        Ok(here.filter_map(|owner| owner.app().parse().ok()).collect())
    };
    let (apps, others) = match of {
        Of::App(_, app) => (vec![app], Vec::new()),
        Of::Any(None) => (logged()?, Vec::new()),
        Of::Any(Some(one)) => logged()?.into_iter().partition(|app| *app == one),
    };
    let each = u64::try_from(apps.len()).ok();
    let each = each.and_then(|count| MOST_BYTES.checked_div(count));
    let nothing = |app| (app, Found::default());
    let mut all: Vec<_> = others.into_iter().map(nothing).collect();
    for app in apps {
        // No app has a name that names no folder.
        let Some(owner) = Owner::new(space, app.as_str()) else {
            continue;
        };
        let found = logs.find(&owner, query)?;
        all.push((app, found.within(each.unwrap_or(MOST_BYTES))));
    }
    Ok(all)
}

/// Whom `chain` speaks for now, if it still does.
fn speaking(chain: &Chain) -> Option<Principal> {
    let now = Deadline::of(SystemTime::now()).nanos();
    let _speaking = chain.session(now, &Trust::keys_only()).ok()?;
    Some(chain.sender())
}

/// What one is to a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// One of those who look after its apps.
    Controller,
    /// None of them.
    Stranger,
}

impl Logging for Answering {
    fn answer(
        self: Arc<Self>,
        asker: Asker,
        question: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>> {
        // One that is too long to tell is as good as none.
        Box::pin(async move {
            self.tell(asker, &question)
                .await
                .encode()
                .unwrap_or_default()
        })
    }
}
