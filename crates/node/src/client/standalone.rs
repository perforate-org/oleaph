//! A node as a search engine of its own ([`oleaph_search`]).
//!
//! An index is a crash fault tolerant namespace of the same name, whose
//! values are searchable: a document is the value at its id, as it was put.
//! The namespaces of the node that are searchable are thus its indexes, and
//! what removes one leaves its namespace, empty and not searchable.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oleaph_client::{Client, Direct, Error, MOST_HITS, Quality};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::SigningKey;
use oleaph_meta::{Assurance, Installing, Meta, MetaError, NamespaceName};
use oleaph_net::{Inbox, Near, Quic, Replica, Wall};
use oleaph_search::{Document, Hit, Id, IndexName, Kept, Search, Shelf, Unserved};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{Install, Searchable, Version, WriteBatch};
use tokio::net::TcpListener;
use tokio::sync::{OnceCell, RwLock};
use tokio::task::{JoinSet, spawn_blocking};

use crate::chores::index::Indexes;
use crate::chores::install::install;
use crate::namespace::{self, Uncreated};

/// How long a change that the node's own shards make by consensus is waited
/// for before a look at whether it is there.
const PAUSE: Duration = Duration::from_millis(10);

/// How many looks a change is given: ten seconds.
const LOOKS: usize = 1000;

/// What a passage that matches as well as can be scores in an index.
const FULL_SCORE: f64 = 16_777_216.0;

/// Serving the node's indexes over HTTP. It stops when dropped.
#[derive(Debug)]
pub struct Engine {
    addr: SocketAddr,
    /// The one task that serves; it is aborted as this drops.
    _serving: JoinSet<()>,
}

impl Engine {
    /// Starts answering the requests of every connection to `listener` from
    /// `indexed`, once it knows which indexes there are.
    ///
    /// # Errors
    ///
    /// When the listener has no address.
    pub fn start(listener: TcpListener, indexed: Indexed) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let mut serving = JoinSet::new();
        let _task = serving.spawn(async move {
            // The node's meta shard has no leader at first.
            while indexed.find().await.is_err() {
                tokio::time::sleep(PAUSE).await;
            }
            oleaph_search::serve(listener, Arc::new(indexed)).await;
        });
        Ok(Self {
            addr,
            _serving: serving,
        })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// The indexes of a node that holds every shard there is.
#[derive(Debug)]
pub struct Indexed {
    client: Client<Near, Wall>,
    inbox: Inbox,
    quic: Quic,
    /// The key of the region's operator, which says where keys are kept.
    operator: SigningKey,
    indexes: Indexes,
    quality: Quality,
    known: Mutex<BTreeMap<IndexName, Arc<Known>>>,
    /// Held while an index is made or removed.
    making: tokio::sync::Mutex<()>,
}

/// An index there is.
#[derive(Debug)]
struct Known {
    namespace: NamespaceId,
    /// Set once searches find what it held when this node started.
    caught_up: OnceCell<()>,
    /// Read while its documents change, and written while it is removed.
    changing: RwLock<()>,
}

impl Known {
    fn new(namespace: NamespaceId) -> Arc<Self> {
        Arc::new(Self {
            namespace,
            caught_up: OnceCell::new(),
            changing: RwLock::default(),
        })
    }
}

impl Indexed {
    /// The indexes among the shards `inbox` delivers to, which `client`
    /// reads and writes and `indexes` keeps, ranked as `quality` says. The
    /// node, whose caller key is `operator`, asks its meta shard through
    /// `quic`.
    #[must_use]
    pub fn new(
        client: Client<Near, Wall>,
        (inbox, quic): (Inbox, Quic),
        operator: SigningKey,
        (indexes, quality): (Indexes, Quality),
    ) -> Self {
        Self {
            client,
            inbox,
            quic,
            operator,
            indexes,
            quality,
            known: Mutex::default(),
            making: tokio::sync::Mutex::default(),
        }
    }

    /// Learns which indexes there are.
    async fn find(&self) -> Result<(), Unserved> {
        let meta = self.meta()?;
        let registry = Meta::new(meta.as_ref(), &self.quic).registry().await;
        let registry = registry.map_err(|error| unasked(&error))?;
        self.learn().await?;
        let found = registry
            .namespaces()
            .filter(|(_, namespace)| registry.searchable(namespace.id()) != Searchable::Not)
            .filter_map(|(name, namespace)| {
                Some((name.to_string().parse().ok()?, Known::new(namespace.id())))
            });
        self.known().extend(found);
        Ok(())
    }

    fn known(&self) -> std::sync::MutexGuard<'_, BTreeMap<IndexName, Arc<Known>>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index called `name`, if there is one.
    fn index(&self, name: &IndexName) -> Result<Arc<Known>, Unserved> {
        let known = self.known().get(name).cloned();
        known.ok_or_else(|| Unserved::NoIndex(name.clone()))
    }

    fn meta(&self) -> Result<Arc<Replica>, Unserved> {
        self.inbox
            .replica(ShardId::META)
            .ok_or(Unserved::Unavailable)
    }

    async fn learn(&self) -> Result<(), Unserved> {
        if self.client.learn().await {
            Ok(())
        } else {
            Err(Unserved::Unavailable)
        }
    }

    /// The index called `name`, made if there is none.
    async fn made(&self, name: &IndexName) -> Result<Arc<Known>, Unserved> {
        let _making = self.making.lock().await;
        if let Ok(known) = self.index(name) {
            return Ok(known);
        }
        let meta = self.meta()?;
        let asking = Meta::new(meta.as_ref(), &self.quic);
        let namespace = named(name)?;
        let created = namespace::create(&self.inbox, &self.quic, &namespace, Assurance::Cft).await;
        let id = match created {
            Ok(shard) => {
                self.learn().await?;
                shard.namespace()
            }
            Err(Uncreated::Taken(taken)) => {
                let registry = asking.registry().await.map_err(|error| unasked(&error))?;
                // A node that stopped as it made the namespace may have
                // left it without its shard.
                namespace::found_again(&self.inbox, &registry, taken.id())
                    .map_err(|error| Unserved::Failed(error.to_string()))?;
                self.learn().await?;
                if registry.searchable(taken.id()) == Searchable::Not {
                    self.is_free(name, taken.id()).await?;
                }
                taken.id()
            }
            Err(Uncreated::Meta(error)) => return Err(unasked(&error)),
            Err(error) => return Err(Unserved::Failed(error.to_string())),
        };
        namespace::keep_in_pages(&asking, &self.operator, &namespace)
            .await
            .map_err(Unserved::Failed)?;
        self.declare(namespace, id, Searchable::Text).await?;
        let known = Known::new(id);
        let _none = self.known().insert(name.clone(), Arc::clone(&known));
        Ok(known)
    }

    /// Whether `namespace` holds nothing: what is not an index may hold what
    /// is not a document.
    async fn is_free(&self, name: &IndexName, namespace: NamespaceId) -> Result<(), Unserved> {
        let direct = Direct::new(&self.client);
        let mut start = Some(Vec::new());
        while let Some(from) = start {
            let page = direct.page(namespace, &from).await;
            let (entries, next) = page.map_err(|error| unread(&error))?.into_parts();
            if !entries.is_empty() {
                return Err(Unserved::Failed(format!(
                    "the namespace {name} holds what was not put as documents"
                )));
            }
            start = next;
        }
        Ok(())
    }

    /// Has the namespace `id`, called `namespace`, be `searchable`, and waits
    /// until it is.
    async fn declare(
        &self,
        namespace: NamespaceName,
        id: NamespaceId,
        searchable: Searchable,
    ) -> Result<(), Unserved> {
        let meta = self.meta()?;
        let installing = Meta::new(meta.as_ref(), &self.quic)
            .install(namespace, Install::Searchable(searchable))
            .await
            .map_err(|error| unasked(&error))?;
        if !matches!(installing, Installing::Installed(_)) {
            return Err(Unserved::Failed(format!("unexpected {installing:?}")));
        }
        for _ in 0..LOOKS {
            // The node does so now and then too.
            let _applied = install(&self.inbox).await;
            let is_so = |replica: &Arc<Replica>| {
                replica.read_local(|state| state.kv().searchable()) == searchable
            };
            if self.replicas(id).iter().all(is_so) {
                return Ok(());
            }
            tokio::time::sleep(PAUSE).await;
        }
        Err(Unserved::Unavailable)
    }

    /// The replicas of the shards of `namespace`: every one, as the node is
    /// alone.
    fn replicas(&self, namespace: NamespaceId) -> Vec<Arc<Replica>> {
        self.inbox
            .replicas()
            .into_iter()
            // It says it is of the default namespace.
            .filter(|replica| replica.shard_id() != ShardId::META)
            .filter(|replica| replica.is_initialized())
            .filter(|replica| replica.shard().namespace() == namespace)
            .collect()
    }

    /// Applies `batch` to the documents of `known`, and waits until searches
    /// find them so.
    async fn change(&self, known: &Known, batch: WriteBatch) -> Result<Kept, Unserved> {
        let written = Direct::new(&self.client)
            .write(known.namespace, batch)
            .await;
        let version = written.map_err(|error| unread(&error))?;
        let caught_up = self.catch_up(known.namespace, |_| version).await;
        Ok(caught_up.map_or(Kept::Stored, |()| Kept::Searchable))
    }

    /// Has searches of `namespace` find all that was put into it until now.
    async fn catch_up_with_all(&self, namespace: NamespaceId) -> Result<(), Unserved> {
        // A replica that starts again holds less than was put, until its
        // shard has a leader, which reads only once it applied the log.
        let replicas = self.replicas(namespace);
        let starts = replicas
            .iter()
            .map(|replica| replica.shard().start().to_vec());
        let starts: Vec<Vec<u8>> = starts.collect();
        let read = Direct::new(&self.client).get_all(namespace, &starts).await;
        let _values = read.map_err(|error| unread(&error))?;
        let now = |replica: &Replica| replica.read_local(|state| state.kv().version());
        self.catch_up(namespace, now).await
    }

    /// Has searches of `namespace` find what each of its replicas held at the
    /// version `until` tells of it.
    async fn catch_up(
        &self,
        namespace: NamespaceId,
        until: impl Fn(&Replica) -> Version,
    ) -> Result<(), Unserved> {
        for replica in self.replicas(namespace) {
            let (indexes, version) = (self.indexes.clone(), until(&replica));
            let caught_up = spawn_blocking(move || indexes.catch_up(&replica, version)).await;
            if !matches!(caught_up, Ok(Ok(()))) {
                return Err(Unserved::Unavailable);
            }
        }
        Ok(())
    }

    /// Removes every document of `namespace`.
    async fn clear(&self, namespace: NamespaceId) -> Result<(), Unserved> {
        let direct = Direct::new(&self.client);
        let mut start = Some(Vec::new());
        while let Some(from) = start {
            let page = direct.page(namespace, &from).await;
            let (entries, next) = page.map_err(|error| unread(&error))?.into_parts();
            if !entries.is_empty() {
                let batch = entries
                    .into_iter()
                    .fold(WriteBatch::new(), |batch, (key, _)| batch.delete(key));
                let _cleared = direct
                    .write(namespace, batch)
                    .await
                    .map_err(|error| unread(&error))?;
            }
            start = next;
        }
        Ok(())
    }
}

impl Shelf for Indexed {
    async fn names(&self) -> Result<Vec<IndexName>, Unserved> {
        Ok(self.known().keys().cloned().collect())
    }

    async fn put(&self, index: &IndexName, documents: Vec<Document>) -> Result<Kept, Unserved> {
        // The last of those with one id stays.
        let documents: BTreeMap<Id, String> = documents
            .into_iter()
            .map(|document| (document.id().clone(), document.as_json().to_owned()))
            .collect();
        let batch = documents
            .into_iter()
            .fold(WriteBatch::new(), |batch, (id, json)| {
                batch.put(id.as_str(), json)
            });
        loop {
            let known = self.made(index).await?;
            let _changing = known.changing.read().await;
            // One removed while this waited is made again.
            if self.index(index).is_ok_and(|now| Arc::ptr_eq(&now, &known)) {
                return self.change(&known, batch).await;
            }
        }
    }

    async fn get(&self, index: &IndexName, id: &Id) -> Result<Option<Document>, Unserved> {
        let namespace = self.index(index)?.namespace;
        let direct = Direct::new(&self.client);
        let stored = direct.get(namespace, id.as_str().as_bytes()).await;
        let stored = stored.map_err(|error| unread(&error))?;
        Ok(stored.and_then(|json| Document::read(id.clone(), json)))
    }

    async fn remove(&self, index: &IndexName, ids: Vec<Id>) -> Result<Kept, Unserved> {
        let known = self.index(index)?;
        let _changing = known.changing.read().await;
        if ids.is_empty() {
            return Ok(Kept::Searchable);
        }
        let batch = ids
            .iter()
            .fold(WriteBatch::new(), |batch, id| batch.delete(id.as_str()));
        self.change(&known, batch).await
    }

    async fn drop_index(&self, index: &IndexName) -> Result<(), Unserved> {
        let _making = self.making.lock().await;
        let known = self.index(index)?;
        let _changing = known.changing.write().await;
        // It is an index until it holds nothing: one half cleared as the
        // node stops can be removed again.
        self.clear(known.namespace).await?;
        self.declare(named(index)?, known.namespace, Searchable::Not)
            .await?;
        let _removed = self.known().remove(index);
        Ok(())
    }

    async fn search(&self, index: &IndexName, search: Search) -> Result<Vec<Hit>, Unserved> {
        let known = self.index(index)?;
        let _caught_up = known
            .caught_up
            .get_or_try_init(|| self.catch_up_with_all(known.namespace))
            .await?;
        let direct = Direct::new(&self.client);
        // Several passages may be of one document.
        let asked = oleaph_client::Search::new(search.query(), MOST_HITS);
        let passages = direct.search(known.namespace, &asked, self.quality).await;
        let mut seen = BTreeSet::new();
        let best: Vec<oleaph_client::Hit> = passages
            .map_err(|error| unread(&error))?
            .into_iter()
            .filter(|passage| seen.insert(passage.key().to_vec()))
            .take(search.limit().into())
            .collect();
        let keys: Vec<Vec<u8>> = best.iter().map(|hit| hit.key().to_vec()).collect();
        let stored = direct.get_all(known.namespace, &keys).await;
        let stored = stored.map_err(|error| unread(&error))?;
        Ok(best
            .iter()
            .zip(stored)
            // One removed since it was found is none.
            .filter_map(|(hit, json)| found(hit, json?))
            .collect())
    }
}

/// `hit`, a passage of the document `json`.
fn found(hit: &oleaph_client::Hit, json: Vec<u8>) -> Option<Hit> {
    let id = std::str::from_utf8(hit.key()).ok()?.parse().ok()?;
    #[expect(clippy::float_arithmetic, reason = "the score as people read it")]
    let score = f64::from(u32::try_from(hit.score()).unwrap_or(u32::MAX)) / FULL_SCORE;
    Some(Hit::new(
        Document::read(id, json)?,
        hit.text().to_owned(),
        score,
    ))
}

/// The name of the namespace that is the index `name`.
fn named(name: &IndexName) -> Result<NamespaceName, Unserved> {
    let named = name.as_str().parse();
    named.map_err(|_| Unserved::Failed(format!("no namespace is called {name}")))
}

/// What is told when the node's shards answer `error`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "every other error is a failure, those to come too"
)]
fn unread(error: &Error) -> Unserved {
    match error {
        Error::Unanswered => Unserved::Unavailable,
        Error::Uncertain => Unserved::Uncertain,
        _ => Unserved::Failed(error.to_string()),
    }
}

/// What is told when the node's meta shard answers `error`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "every other error is a failure, those to come too"
)]
fn unasked(error: &MetaError) -> Unserved {
    match error {
        MetaError::NoLeader | MetaError::Unreachable { .. } | MetaError::Consensus(_) => {
            Unserved::Unavailable
        }
        _ => Unserved::Failed(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_may_pass_is_told_apart_from_a_failure() {
        assert_eq!(unread(&Error::Unanswered), Unserved::Unavailable);
        assert_eq!(unread(&Error::Uncertain), Unserved::Uncertain);
        let failed = Error::Contended;
        assert_eq!(unread(&failed), Unserved::Failed(failed.to_string()));
        assert_eq!(unasked(&MetaError::NoLeader), Unserved::Unavailable);
        let unsure = MetaError::Contended;
        assert_eq!(unasked(&unsure), Unserved::Failed(unsure.to_string()));
    }
}
