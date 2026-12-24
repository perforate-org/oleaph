//! A namespace of a cluster joined, asked in bytes.

use std::future::Future;
use std::sync::Arc;

use oleaph_client::{Direct, Page};
use oleaph_graph::{Answer as GraphAnswer, Applied, Found};
use oleaph_query::{Catalogs, Queries};
use oleaph_sdk::{Raw, Watched};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;

use crate::failure::Failure;
use crate::frame::{self, Answer, Writes};
use crate::graph;
use crate::link::{Joined, Link};
use crate::query::{self, Query};

/// A namespace of a cluster joined, whose keys and values are bytes.
#[derive(Debug, Clone)]
pub struct Namespace {
    link: Link,
    id: NamespaceId,
}

impl Namespace {
    pub(crate) const fn new(link: Link, id: NamespaceId) -> Self {
        Self { link, id }
    }

    /// What `work` ends with on the cluster, if it is not left yet: leaving
    /// it later does not fail the call.
    fn answer<A, W>(&self, work: A) -> impl Future<Output = Answer> + Send + use<A, W>
    where
        A: FnOnce(NamespaceId, Arc<Joined>) -> W + Send + 'static,
        W: Future<Output = Answer> + Send + 'static,
    {
        let (here, joined) = (self.id, self.link.joined());
        async move { work(here, joined?).await }
    }

    /// The value `key` holds, or nothing.
    pub fn get(&self, key: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let key = Raw::new(key);
        self.answer(move |here, joined| async move {
            Ok(joined.db().get(&frame::whole(here), &key).await?)
        })
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    pub fn get_many(&self, keys: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let keys = frame::keys(keys);
        self.answer(move |here, joined| async move {
            let held = joined.db().get_all(&frame::whole(here), &keys?).await?;
            Ok(Some(frame::values(&held)?))
        })
    }

    /// The entries from `start` on, before `end` if there is one, as a
    /// frame.
    pub fn range(
        &self,
        start: &[u8],
        end: Option<&[u8]>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        let (start, end) = (Raw::new(start), end.map(Raw::new));
        self.answer(move |here, joined| async move {
            let (db, map) = (joined.db(), frame::whole(here));
            let entries = match end {
                Some(end) => db.range(&map, start..end).await?,
                None => db.range(&map, start..).await?,
            };
            Ok(Some(frame::entries(&entries)?))
        })
    }

    /// The first of the entries from `start` on, before `end` if there is
    /// one, about a megabyte of them, and where the next page starts, as a
    /// frame.
    pub fn page(
        &self,
        start: &[u8],
        end: Option<&[u8]>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        let span = frame::span(start, end);
        self.answer(move |here, joined| async move {
            let page = match span {
                Some(span) => Direct::new(joined.client()).page_of(here, &span).await?,
                None => Page::new(Vec::new(), None),
            };
            Ok(Some(frame::page(page)?))
        })
    }

    /// Applies the writes of the frame `writes`, all or none, and answers
    /// what its adds came to, as a frame. When any has a condition, one
    /// shard must hold all their keys.
    pub fn write(&self, writes: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let writes = frame::writes(self.id, writes);
        self.answer(move |_, joined| async move {
            match writes? {
                Writes::Plain(batch) => {
                    joined.db().write(batch).await?;
                    Ok(None)
                }
                Writes::Guarded(guarded) => {
                    let sums = joined.db().run(guarded).await?;
                    Ok(Some(frame::sums(&sums)))
                }
            }
        })
    }

    /// What the graph read of the frame `read` finds, as a frame.
    pub fn read_graph(&self, read: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let read = graph::read(read);
        self.answer(move |here, joined| async move {
            let direct = Direct::new(joined.client());
            let found = direct.read_graph(here, read?).await??;
            Ok(Some(graph::findings([found])?))
        })
    }

    /// What the graph change of the frame `change` did, as a frame.
    pub fn change_graph(&self, change: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let change = graph::change(change);
        self.answer(move |here, joined| async move {
            let direct = Direct::new(joined.client());
            let answer = direct.change_graph(here, change?).await?;
            Ok(Some(graph::applied(answer)?))
        })
    }

    /// Adds the node the frame `node` asks for: its number, as a change
    /// answers it.
    pub fn add_node(&self, node: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let node = graph::newcomer(node);
        self.answer(move |here, joined| async move {
            let (labels, near) = node?;
            let direct = Direct::new(joined.client());
            let added = direct.add_vertex(here, &labels, &near).await??;
            let answer = GraphAnswer::Applied(Applied::Added(added));
            Ok(Some(graph::applied(answer)?))
        })
    }

    /// What the query of the frame `asked` answers, as a frame.
    pub fn query(&self, asked: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let asked = Query::read(asked);
        self.answer(move |here, joined| async move {
            let (text, parameters) = asked?.into_parts();
            let queries = Queries::knowing(joined.client(), joined.known());
            let answer = queries.ask(here, text, &parameters).await?;
            Ok(Some(query::answer(&answer)?))
        })
    }

    /// Calls the label of the frame `named` what it says.
    pub fn name_label(&self, named: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let named = query::naming(named);
        self.answer(move |here, joined| async move {
            let (number, named) = named?;
            let catalogs = Catalogs::new(joined.client());
            let _names = catalogs.call(here, number, &named).await?;
            Ok(None)
        })
    }

    /// The graph as it is now, for reads that agree with each other.
    ///
    /// # Errors
    ///
    /// When the cluster was left.
    pub fn snapshot(&self) -> Result<Snapshot, Failure> {
        let joined = self.link.joined()?;
        let now = oleaph_client::Snapshot::now(joined.client(), self.id);
        Ok(Snapshot {
            namespace: self.clone(),
            moment: now.moment(),
        })
    }

    /// What `key` holds, to write to it while it still does.
    ///
    /// # Errors
    ///
    /// When it could not be read.
    pub fn look(&self, key: &[u8]) -> impl Future<Output = Result<Look, Failure>> + Send + use<> {
        let (namespace, key, joined) = (self.clone(), Raw::new(key), self.link.joined());
        async move {
            let map = frame::whole(namespace.id);
            let (held, watched) = joined?.db().look(&map, &key).await?;
            Ok(Look {
                namespace,
                held,
                watched,
            })
        }
    }
}

/// The graph of a namespace as of one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    namespace: Namespace,
    moment: Deadline,
}

impl Snapshot {
    /// What each graph read of the frame `reads` finds, in their order, as
    /// a frame.
    pub fn read(&self, reads: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let (moment, reads) = (self.moment, graph::reads(reads));
        self.namespace.answer(move |here, joined| async move {
            let snapshot = oleaph_client::Snapshot::at(joined.client(), here, moment);
            let found = snapshot.read(&reads?).await?;
            let found: Vec<_> = found.into_iter().collect::<Result<_, _>>()?;
            Ok(Some(graph::findings(found)?))
        })
    }

    /// The nodes the walk of the frame `walk` comes to, as a frame.
    pub fn follow(&self, walk: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let (moment, walk) = (self.moment, graph::walk(walk));
        self.namespace.answer(move |here, joined| async move {
            let (steps, starts) = walk?;
            let snapshot = oleaph_client::Snapshot::at(joined.client(), here, moment);
            let reached = snapshot.follow(starts, &steps).await??;
            let found = Found::Neighbors(reached.into_iter().collect());
            Ok(Some(graph::findings([found])?))
        })
    }
}

/// What a key held as it was looked at.
#[derive(Debug, Clone)]
pub struct Look {
    namespace: Namespace,
    held: Option<Vec<u8>>,
    watched: Watched,
}

impl Look {
    /// The value it held, or nothing.
    #[must_use]
    pub fn held(&self) -> Option<&[u8]> {
        self.held.as_deref()
    }

    /// Applies the writes of the frame `writes` on the shard that holds the
    /// key, if it was not written since: otherwise the call fails as
    /// `conflict`.
    pub fn write(&self, writes: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let guarded = frame::guarded(self.namespace.id, writes);
        let watched = self.watched.clone();
        self.namespace.answer(move |_, joined| async move {
            joined.db().run_while(guarded?, watched).await?;
            Ok(None)
        })
    }
}
