//! What JavaScript sees: a cluster joined, its namespaces, and what a key
//! held as it was looked at. `ts/` wraps each; programs use those.
//!
//! A function here runs on JavaScript's thread only to copy what it was
//! handed, since JavaScript may write to a buffer it passed as soon as the
//! call returns, and to start the work on Tokio's threads. A read or a
//! write is told the number JavaScript knows the call by, which its answer
//! comes back with. What is called less often returns a promise, which
//! rejects with an error whose `code` says what kind of failure it was.
#![expect(
    clippy::missing_errors_doc,
    clippy::needless_pass_by_value,
    reason = "`#[napi]` takes arguments by value, and every call fails as the module says"
)]

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use napi::Env;
use napi::bindgen_prelude::{Buffer, BufferSlice, Function, PromiseRaw, ToNapiValue};
use napi_derive::napi;
use oleaph_client::{Client, Direct, Page};
use oleaph_crypto::KeyPurpose;
use oleaph_graph::{Answer as GraphAnswer, Applied, Found};
use oleaph_join::{Entry, peer, resolve, secret};
use oleaph_meta::NamespaceName;
use oleaph_net::{Endpoint, Quic, Wall};
use oleaph_query::{Catalogs, Known, Queries};
use oleaph_sdk::{Db, Raw, Watched};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

use crate::answers::Answers;
use crate::failure::{Code, Failure};
use crate::frame::{self, Answer};
use crate::graph;
use crate::query::{self, Query};

/// A cluster joined: the client, the endpoint it reaches it through, and
/// the names its queries have read.
#[derive(Debug)]
struct Joined {
    client: Client<Quic, Wall>,
    known: Arc<Known>,
    _endpoint: Endpoint,
}

/// The cluster joined, until it is left: what is under way finishes first.
#[derive(Debug, Clone)]
struct Link {
    joined: Arc<Mutex<Option<Arc<Joined>>>>,
    answers: Answers,
}

impl Link {
    fn new(joined: Joined, answers: Answers) -> Self {
        Self {
            joined: Arc::new(Mutex::new(Some(Arc::new(joined)))),
            answers,
        }
    }

    fn joined(&self) -> Result<Arc<Joined>, Failure> {
        let joined = self.joined.lock().clone();
        joined.ok_or_else(|| Failure::new(Code::Closed, &"the client was closed"))
    }

    /// Answers the call `id` with what `work` ends with on the cluster, if
    /// it is not left yet: leaving it later does not fail the call.
    fn answer<W: Future<Output = Answer> + Send + 'static>(
        &self,
        id: u32,
        work: impl FnOnce(Arc<Joined>) -> W + Send + 'static,
    ) {
        let joined = self.joined();
        self.answers.answer(id, async move { work(joined?).await });
    }

    fn leave(&self) {
        drop(self.joined.lock().take());
    }
}

/// What reads and writes through `joined`.
const fn db(joined: &Joined) -> Db<'_, Client<Quic, Wall>> {
    Db::new(&joined.client)
}

/// The promise of what `work` ends with, as `shown` hands it to
/// JavaScript.
fn promise<'env, T: Send + 'static, V: ToNapiValue>(
    env: &'env Env,
    work: impl Future<Output = Result<T, Failure>> + Send + 'static,
    shown: impl FnOnce(&'env Env, T) -> napi::Result<V> + 'static,
) -> napi::Result<PromiseRaw<'env, V>> {
    env.spawn_future_with_callback(
        async move { Ok(work.await) },
        move |env, ended| match ended {
            Ok(value) => shown(env, value),
            Err(failure) => Err(failure.thrown(*env)),
        },
    )
}

/// Joins a cluster as the client whose secret is in `dir`, asking `peers`,
/// each `<id>=<addr>,<key>`, first, and believing the charters in the
/// files `charters`. `take` is handed the answers of its calls.
#[napi]
pub fn connect<'env>(
    env: &'env Env,
    dir: String,
    peers: Vec<String>,
    charters: Vec<String>,
    take: Function<'env, Buffer, ()>,
) -> napi::Result<PromiseRaw<'env, Cluster>> {
    let answers = Answers::to(&take)?;
    let work = async move {
        let peers = peers
            .iter()
            .map(|text| {
                let wrong = || Failure::new(Code::Invalid, &format!("{text}: not a peer"));
                peer(text).ok_or_else(wrong)
            })
            .collect::<Result<_, _>>()?;
        let charters = charters.into_iter().map(PathBuf::from).collect();
        let (endpoint, client) = Entry::new(dir, peers, charters).join().await?;
        Ok(Joined {
            client,
            known: Arc::default(),
            _endpoint: endpoint,
        })
    };
    promise(env, work, |_, joined| {
        Ok(Cluster {
            link: Link::new(joined, answers),
        })
    })
}

/// The public key a node lets the client whose secret is in `dir` in by.
#[napi]
pub fn client_key(env: Env, dir: String) -> napi::Result<String> {
    secret::load_or_create(dir.as_ref())
        .map(|(secret, _)| secret.public_key(KeyPurpose::Transport).to_string())
        .map_err(|error| Failure::new(Code::Io, &error).thrown(env))
}

/// A cluster joined.
#[napi]
#[derive(Debug)]
pub struct Cluster {
    link: Link,
}

#[napi]
impl Cluster {
    /// The namespace named `name`.
    #[napi]
    pub fn namespace<'env>(
        &self,
        env: &'env Env,
        name: String,
    ) -> napi::Result<PromiseRaw<'env, Namespace>> {
        let (link, joined) = (self.link.clone(), self.link.joined());
        let work = async move {
            let joined = joined?;
            let name: NamespaceName = name
                .parse()
                .map_err(|error| Failure::new(Code::Invalid, &error))?;
            let id = resolve(&joined.client, &name).await?;
            Ok(Namespace { link, id })
        };
        promise(env, work, |_, namespace| Ok(namespace))
    }

    /// Leaves the cluster once what is under way is done.
    #[napi]
    pub fn close(&self) {
        self.link.leave();
    }
}

/// A namespace of a cluster joined, whose keys and values are bytes.
#[napi]
#[derive(Debug, Clone)]
pub struct Namespace {
    link: Link,
    id: NamespaceId,
}

#[napi]
impl Namespace {
    /// The value `key` holds, or nothing.
    #[napi]
    pub fn get(&self, id: u32, key: &[u8]) {
        let (here, key) = (self.id, Raw::new(key));
        self.link.answer(id, move |joined| async move {
            Ok(db(&joined).get(&frame::whole(here), &key).await?)
        });
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    #[napi]
    pub fn get_all(&self, id: u32, keys: &[u8]) {
        let (here, keys) = (self.id, frame::keys(keys));
        self.link.answer(id, move |joined| async move {
            let map = frame::whole(here);
            let held = db(&joined).get_all(&map, &keys?).await?;
            Ok(Some(frame::values(&held)?))
        });
    }

    /// The entries from `start` on, before `end` if there is one, as a
    /// frame.
    #[napi]
    pub fn range(&self, id: u32, start: &[u8], end: Option<&[u8]>) {
        let (here, start, end) = (self.id, Raw::new(start), end.map(Raw::new));
        self.link.answer(id, move |joined| async move {
            let (db, map) = (db(&joined), frame::whole(here));
            let entries = match end {
                Some(end) => db.range(&map, start..end).await?,
                None => db.range(&map, start..).await?,
            };
            Ok(Some(frame::entries(&entries)?))
        });
    }

    /// The first of the entries from `start` on, before `end` if there is
    /// one, about a megabyte of them, and where the next page starts, as a
    /// frame.
    #[napi]
    pub fn page(&self, id: u32, start: &[u8], end: Option<&[u8]>) {
        let (here, span) = (self.id, frame::span(start, end));
        self.link.answer(id, move |joined| async move {
            let page = match span {
                Some(span) => Direct::new(&joined.client).page_of(here, &span).await?,
                None => Page::new(Vec::new(), None),
            };
            Ok(Some(frame::page(page)?))
        });
    }

    /// Applies the puts and removes of the frame `writes`, all or none.
    #[napi]
    pub fn write(&self, id: u32, writes: &[u8]) {
        let batch = frame::batch(self.id, writes);
        self.link.answer(id, move |joined| async move {
            db(&joined).write(batch?).await?;
            Ok(None)
        });
    }

    /// Applies the writes of the frame `writes` on their one shard, all
    /// or, when a condition does not hold, none.
    #[napi]
    pub fn run(&self, id: u32, writes: &[u8]) {
        let guarded = frame::guarded(self.id, writes);
        self.link.answer(id, move |joined| async move {
            db(&joined).run(guarded?).await?;
            Ok(None)
        });
    }

    /// What the graph read of the frame `read` finds, as a frame.
    #[napi]
    pub fn read_graph(&self, id: u32, read: &[u8]) {
        let (here, read) = (self.id, graph::read(read));
        self.link.answer(id, move |joined| async move {
            let direct = Direct::new(&joined.client);
            let found = direct.read_graph(here, read?).await??;
            Ok(Some(graph::findings([found])?))
        });
    }

    /// What the graph change of the frame `change` did, as a frame.
    #[napi]
    pub fn change_graph(&self, id: u32, change: &[u8]) {
        let (here, change) = (self.id, graph::change(change));
        self.link.answer(id, move |joined| async move {
            let direct = Direct::new(&joined.client);
            let answer = direct.change_graph(here, change?).await?;
            Ok(Some(graph::applied(answer)?))
        });
    }

    /// Adds the node the frame `node` asks for: its number, as a change
    /// answers it.
    #[napi]
    pub fn add_node(&self, id: u32, node: &[u8]) {
        let (here, node) = (self.id, graph::newcomer(node));
        self.link.answer(id, move |joined| async move {
            let (labels, near) = node?;
            let direct = Direct::new(&joined.client);
            let added = direct.add_vertex(here, &labels, &near).await??;
            let answer = GraphAnswer::Applied(Applied::Added(added));
            Ok(Some(graph::applied(answer)?))
        });
    }

    /// What the query of the frame `asked` answers, as a frame.
    #[napi]
    pub fn gql(&self, id: u32, asked: &[u8]) {
        let (here, asked) = (self.id, Query::read(asked));
        self.link.answer(id, move |joined| async move {
            let asked = asked?;
            let queries = Queries::knowing(&joined.client, Arc::clone(&joined.known));
            let answer = queries.gql(here, asked.text(), asked.parameters()).await?;
            Ok(Some(query::answer(&answer)?))
        });
    }

    /// Calls the label of the frame `named` what it says.
    #[napi]
    pub fn name_label(&self, id: u32, named: &[u8]) {
        let (here, named) = (self.id, query::naming(named));
        self.link.answer(id, move |joined| async move {
            let (number, named) = named?;
            let catalogs = Catalogs::new(&joined.client);
            let _names = catalogs.call(here, number, &named).await?;
            Ok(None)
        });
    }

    /// The graph as it is now, for reads that agree with each other.
    #[napi]
    pub fn snapshot(&self, env: Env) -> napi::Result<Snapshot> {
        let joined = self.link.joined().map_err(|failure| failure.thrown(env))?;
        let now = oleaph_client::Snapshot::now(&joined.client, self.id);
        Ok(Snapshot {
            namespace: self.clone(),
            moment: now.moment(),
        })
    }

    /// What `key` holds, to write to it while it still does.
    #[napi]
    pub fn look<'env>(&self, env: &'env Env, key: &[u8]) -> napi::Result<PromiseRaw<'env, Look>> {
        let (this, key, joined) = (self.clone(), Raw::new(key), self.link.joined());
        let work = async move {
            let joined = joined?;
            let (held, watched) = db(&joined).look(&frame::whole(this.id), &key).await?;
            Ok(Look {
                namespace: this,
                held,
                watched,
            })
        };
        promise(env, work, |_, look| Ok(look))
    }
}

/// The graph of a namespace as of one moment.
#[napi]
#[derive(Debug)]
pub struct Snapshot {
    namespace: Namespace,
    moment: Deadline,
}

#[napi]
impl Snapshot {
    /// What each graph read of the frame `reads` finds, in their order, as
    /// a frame.
    #[napi]
    pub fn read(&self, id: u32, reads: &[u8]) {
        let (here, moment, reads) = (self.namespace.id, self.moment, graph::reads(reads));
        self.namespace.link.answer(id, move |joined| async move {
            let snapshot = oleaph_client::Snapshot::at(&joined.client, here, moment);
            let found = snapshot.read(&reads?).await?;
            let found: Vec<_> = found.into_iter().collect::<Result<_, _>>()?;
            Ok(Some(graph::findings(found)?))
        });
    }

    /// The nodes the walk of the frame `walk` comes to, as a frame.
    #[napi]
    pub fn follow(&self, id: u32, walk: &[u8]) {
        let (here, moment, walk) = (self.namespace.id, self.moment, graph::walk(walk));
        self.namespace.link.answer(id, move |joined| async move {
            let (steps, starts) = walk?;
            let snapshot = oleaph_client::Snapshot::at(&joined.client, here, moment);
            let reached = snapshot.follow(starts, &steps).await??;
            let found = Found::Neighbors(reached.into_iter().collect());
            Ok(Some(graph::findings([found])?))
        });
    }
}

/// What a key held as it was looked at.
#[napi]
#[derive(Debug)]
pub struct Look {
    namespace: Namespace,
    held: Option<Vec<u8>>,
    watched: Watched,
}

#[napi]
impl Look {
    /// The value it held, or nothing.
    #[napi]
    pub fn held<'env>(&self, env: &'env Env) -> napi::Result<Option<BufferSlice<'env>>> {
        self.held
            .as_ref()
            .map(|value| BufferSlice::copy_from(env, value))
            .transpose()
    }

    /// Applies the writes of the frame `writes` as [`Namespace::run`]
    /// does, if the key was not written since: otherwise the call fails as
    /// `outdated`.
    #[napi]
    pub fn run(&self, id: u32, writes: &[u8]) {
        let (namespace, watched) = (&self.namespace, self.watched.clone());
        let guarded = frame::guarded(namespace.id, writes);
        namespace.link.answer(id, move |joined| async move {
            db(&joined).run_while(guarded?, watched).await?;
            Ok(None)
        });
    }
}
