//! What a node answers those who ask what the apps that ran on it logged, and
//! what statements it was asked: its cluster's nodes, and the controllers of
//! the spaces.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_consensus::Replicated as _;
use oleaph_crypto::{Chain, Principal, Trust, VerifyingKey};
use oleaph_logs::{Found, Later, Logs, Query};
use oleaph_meta::{Controlling, Outside, SpaceName};
use oleaph_net::{Asker, Inbox, Logging, Quic, Replicas};
use oleaph_shard::SpaceId;
use oleaph_statements::{Statement, Statements, Summary};
use oleaph_storage::Deadline;

use crate::args::looking::Source;
use crate::client::watch::question::{
    Counting, Inquiry, News, Of, Question, Revealing, Tailing, Told,
};

/// The most calls told of at once.
const MOST: usize = 10_000;
/// About how many bytes of them are told at once.
const MOST_BYTES: u64 = 16_777_216;
/// About how many bytes one is told at once who goes on asking.
const AT_ONCE: u64 = 4_194_304;

/// What answers for the logs of a node, and for the statements it was asked.
#[derive(Debug)]
pub struct Answering {
    /// Whoever holds them closes them, whatever is asked.
    logs: Weak<Logs>,
    statements: Weak<Statements>,
    /// What the node knows its cluster by, whose meta shard tells who
    /// controls a CFT space.
    inbox: Inbox,
    quic: Quic,
    /// Its replicas of BFT shards, whose terms tell who controls them.
    committees: Replicas,
}

impl Answering {
    /// What answers for `logs` and `statements`, those of a node that reaches others through
    /// `quic` and holds the replicas that `inbox` reaches, and `committees`.
    #[must_use]
    pub fn new(
        (logs, statements): (&Arc<Logs>, &Arc<Statements>),
        (inbox, quic): (Inbox, Quic),
        committees: Replicas,
    ) -> Self {
        Self {
            logs: Arc::downgrade(logs),
            statements: Arc::downgrade(statements),
            inbox,
            quic,
            committees,
        }
    }

    /// What `asker` is told who asked `inquiry`.
    async fn tell(&self, asker: Asker, inquiry: &[u8]) -> io::Result<Vec<u8>> {
        match Inquiry::decode(inquiry) {
            Ok(Inquiry::Logs(question)) => self.logged(asker, question).await.encode(),
            Ok(Inquiry::Statements(counting)) => self.counted(asker, counting).await.encode(),
            Ok(Inquiry::Values(revealing)) => self.revealed(asker, revealing).await.encode(),
            Ok(Inquiry::Tail(tailing)) => self.tailed(asker, tailing).await.encode(),
            Err(error) => Told::<(Source, Found)>::Failed(error.to_string()).encode(),
        }
    }

    /// What `asker` is told of the logs that `question` asks for.
    async fn logged(&self, asker: Asker, question: Question) -> Told<(Source, Found)> {
        let (space, of, query) = question.into_parts();
        let name = match &of {
            // Whoever controls a space has no say over the nodes that keep it.
            Of::Named(_, Source::Node) | Of::Any(_) => None,
            Of::Named(name, _) => Some(name),
        };
        if let Err(refused) = self.lets(asker, (space, name)).await {
            return refused;
        }
        let logs = self.logs.upgrade();
        let query = query.at_most(MOST);
        look(logs, move |logs| find(logs, (space, of), &query)).await
    }

    /// What `asker` is told of the logs that came since those that `tailing`
    /// tells of.
    async fn tailed(&self, asker: Asker, tailing: Tailing) -> Told<(Source, Later)> {
        if let Err(refused) = self.lets(asker, tailing.space()).await {
            return refused;
        }
        look(self.logs.upgrade(), move |logs| news(logs, &tailing)).await
    }

    /// What `asker` is told of the statements that `counting` asks for.
    async fn counted(&self, asker: Asker, counting: Counting) -> Told<(Statement, Summary)> {
        let (space, name, since) = counting.into_parts();
        if let Err(refused) = self.lets(asker, (space, name.as_ref())).await {
            return refused;
        }
        let since = UNIX_EPOCH.checked_add(Duration::from_millis(since.millis()));
        let now = SystemTime::now();
        let period = since.unwrap_or(now)..=now;
        look(self.statements.upgrade(), move |statements| {
            statements.asked(space.get().into(), period)
        })
        .await
    }

    /// Has the values noted that `revealing` asks for, if `asker` may see them.
    async fn revealed(&self, asker: Asker, revealing: Revealing) -> Told<(Statement, Summary)> {
        let ((space, name), lasting) = revealing.into_parts();
        let who = if let Asker::Client(key, chain) = &asker {
            let sender = chain.as_ref().map(|chain| chain.sender());
            sender.unwrap_or_else(|| Principal::of(key)).to_string()
        } else {
            "an operator".to_owned()
        };
        if let Err(refused) = self.lets(asker, (space, name.as_ref())).await {
            return refused;
        }
        look(self.statements.upgrade(), move |statements| {
            statements.reveal(space.get().into(), lasting, &who);
            Ok(Vec::new())
        })
        .await
    }

    /// Lets `asker` see what is kept of `space`, which it calls `name`, or
    /// tells it that it may not.
    async fn lets<P>(
        &self,
        asker: Asker,
        (space, name): (SpaceId, Option<&SpaceName>),
    ) -> Result<(), Told<P>> {
        let (key, chain) = match asker {
            Asker::Node => return Ok(()),
            Asker::Client(key, chain) => (key, chain),
            _ => return Err(Told::Barred),
        };
        let name = name.ok_or(Told::Barred)?;
        let standing = match self.chartered(space, chain.as_deref()) {
            Some(standing) => Ok(standing),
            None => self.recorded(&key, (space, name)).await,
        };
        match standing.map_err(Told::Failed)? {
            Standing::Controller => Ok(()),
            Standing::Stranger => Err(Told::Barred),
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

/// What `find` finds in `kept`, which are gone as the node stops.
async fn look<K: Send + Sync + 'static, P: Send + 'static>(
    kept: Option<Arc<K>>,
    find: impl FnOnce(&K) -> io::Result<Vec<P>> + Send + 'static,
) -> Told<P> {
    let Some(kept) = kept else {
        return Told::Failed("the node stops".to_owned());
    };
    match tokio::task::spawn_blocking(move || find(&kept)).await {
        Ok(Ok(found)) => Told::Found(found),
        Ok(Err(error)) => Told::Failed(error.to_string()),
        Err(error) => Told::Failed(error.to_string()),
    }
}

/// What has logs of `space` in `logs`.
fn logged(logs: &Logs, space: SpaceId) -> io::Result<Vec<Source>> {
    let owners = logs.owners()?;
    let here = owners
        .iter()
        .filter(|owner| owner.space() == Some(space.get().into()));
    Ok(here.filter_map(Source::of).collect())
}

/// What `logs` has after what `tailing` tells of.
fn news(logs: &Logs, tailing: &Tailing) -> io::Result<News> {
    let (space, _) = tailing.space();
    let mut asked = logged(logs, space)?;
    asked.retain(|source| tailing.from(source).is_some());
    let each = u64::try_from(asked.len()).ok();
    let each = each.and_then(|count| AT_ONCE.checked_div(count));
    let mut news = News::new();
    for source in asked {
        let (Some(owner), Some(place)) = (source.owner(space), tailing.from(&source)) else {
            continue;
        };
        let later = logs.after(&owner, place, each.unwrap_or(AT_ONCE))?;
        if later != Later::new(Found::default(), place) {
            news.push((source, later));
        }
    }
    Ok(news)
}

/// What `logs` has of what `query` asks for of the logs `of` `space`.
fn find(
    logs: &Logs,
    (space, of): (SpaceId, Of),
    query: &Query,
) -> io::Result<Vec<(Source, Found)>> {
    let logged = || logged(logs, space);
    let (wanted, others) = match of {
        Of::Named(_, source) => (vec![source], Vec::new()),
        Of::Any(None) => (logged()?, Vec::new()),
        Of::Any(Some(Source::Node)) => (vec![Source::Node], Vec::new()),
        Of::Any(Some(one)) => logged()?.into_iter().partition(|source| *source == one),
    };
    let each = u64::try_from(wanted.len()).ok();
    let each = each.and_then(|count| MOST_BYTES.checked_div(count));
    let nothing = |source| (source, Found::default());
    let mut all: Vec<_> = others.into_iter().map(nothing).collect();
    for source in wanted {
        // No app has a name that names no folder.
        let Some(owner) = source.owner(space) else {
            continue;
        };
        let found = logs.find(&owner, query)?;
        all.push((source, found.within(each.unwrap_or(MOST_BYTES))));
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
        Box::pin(async move { self.tell(asker, &question).await.unwrap_or_default() })
    }
}
