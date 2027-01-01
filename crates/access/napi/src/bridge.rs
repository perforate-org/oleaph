//! What JavaScript sees: a cluster joined, its spaces, and what a key
//! held as it was looked at. `ts/` wraps each; programs use those.
//!
//! A function here runs on JavaScript's thread only to copy what it was
//! handed, and to start the work on Tokio's threads. A read or a write is
//! told the number JavaScript knows the call by, which its answer comes back
//! with. What is called less often returns a promise, which rejects with an
//! error whose `code` says what kind of failure it was.
#![expect(
    clippy::missing_errors_doc,
    clippy::needless_pass_by_value,
    reason = "`#[napi]` takes arguments by value, and every call fails as the module says"
)]

use std::future::Future;
use std::path::PathBuf;

use napi::bindgen_prelude::{Buffer, BufferSlice, Function, PromiseRaw, ToNapiValue};
use napi::{Env, JsError};
use napi_derive::napi;
use oleaph_driver::{Failure, GivenKey};

use crate::answers::Answers;

/// The error a promise rejects with: an `Error` of `env` whose `code` is the
/// kind of `failure`.
fn thrown(failure: &Failure, env: Env) -> napi::Error {
    let error = napi::Error::new(failure.code(), failure.message().to_owned());
    JsError::from(error).into_unknown(env).into()
}

/// The promise of what `work` ends with, as `shown` hands it to
/// JavaScript.
fn promise<T: Send + 'static, V: ToNapiValue>(
    env: &Env,
    work: impl Future<Output = Result<T, Failure>> + Send + 'static,
    shown: impl FnOnce(T) -> V + 'static,
) -> napi::Result<PromiseRaw<'_, V>> {
    env.spawn_future_with_callback(
        async move { Ok(work.await) },
        move |env, ended| match ended {
            Ok(value) => Ok(shown(value)),
            Err(failure) => Err(thrown(&failure, *env)),
        },
    )
}

/// The key a client goes by: a secret, or a directory that keeps one.
#[napi(object, object_to_js = false)]
#[derive(Debug)]
#[non_exhaustive]
pub struct Holding {
    /// The secret.
    pub key: Option<String>,
    /// The directory.
    pub key_dir: Option<String>,
}

impl Holding {
    fn given(self) -> GivenKey {
        GivenKey::new(self.key, self.key_dir.map(PathBuf::from))
    }
}

/// What else a client joins a cluster with.
#[napi(object, object_to_js = false)]
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Joining {
    /// The files of the charters it believes.
    pub charters: Vec<String>,
    /// How many bytes of copies there is room for.
    pub cache: Option<u32>,
}

/// Joins the cluster at `url`, whose calls hand their answers to `take`, as the
/// client that goes by the key of `holding`.
#[napi]
pub fn connect<'env>(
    env: &'env Env,
    url: Option<String>,
    holding: Holding,
    joining: Joining,
    take: Function<'env, Buffer, ()>,
) -> napi::Result<PromiseRaw<'env, Cluster>> {
    let answers = Answers::to(&take)?;
    let charters = joining.charters.into_iter().map(PathBuf::from).collect();
    let cache = joining.cache.and_then(|bytes| usize::try_from(bytes).ok());
    let work = oleaph_driver::Cluster::join(url, holding.given(), charters, cache);
    promise(env, work, |joined| Cluster { joined, answers })
}

/// The public key a node lets the client in by that goes by the key of
/// `holding`.
#[napi]
pub fn public_key(env: Env, holding: Holding) -> napi::Result<String> {
    let public = holding.given().public();
    public.map_err(|failure| thrown(&failure, env))
}

/// A key of a client, and its public half.
#[napi(object, object_from_js = false)]
#[derive(Debug)]
#[non_exhaustive]
pub struct NewKey {
    /// What the client goes by: a secret.
    pub key: String,
    /// What a node lets it in by.
    pub public_key: String,
}

/// A new key of a client.
#[napi]
pub fn new_key(env: Env) -> napi::Result<NewKey> {
    let (key, public_key) = oleaph_driver::new_key().map_err(|failure| thrown(&failure, env))?;
    Ok(NewKey { key, public_key })
}

/// The principal of the user whom the program knows as `id`.
#[napi]
#[must_use]
pub fn principal_of(id: String) -> String {
    oleaph_driver::principal_of(&id)
}

/// The query `text`, in `"sql"` or `"gql"`, with a `?` for each value in it.
#[napi]
#[must_use]
pub fn shape(language: String, text: String) -> String {
    oleaph_driver::shape(&language, &text)
}

/// A cluster joined.
#[napi]
#[derive(Debug)]
pub struct Cluster {
    joined: oleaph_driver::Cluster,
    answers: Answers,
}

#[napi]
impl Cluster {
    /// The space named `name`, or else the one the URL names.
    #[napi]
    pub fn space<'env>(
        &self,
        env: &'env Env,
        name: Option<String>,
    ) -> napi::Result<PromiseRaw<'env, Space>> {
        let answers = self.answers.clone();
        promise(env, self.joined.space(name), |here| Space { here, answers })
    }

    /// Lets the call `id`, which is made next, be stopped.
    #[napi]
    pub fn stoppable(&self, id: u32) {
        self.answers.stoppable(id);
    }

    /// Stops the call `id`, if it only reads. Nobody waits for it any more.
    #[napi]
    pub fn stop(&self, id: u32) {
        self.answers.stop(id);
    }

    /// Leaves the cluster once what is under way is done.
    #[napi]
    pub fn close(&self) {
        let _was_joined = self.joined.leave();
    }
}

/// A space of a cluster joined, whose keys and values are bytes: each
/// call is as `oleaph_driver::Space` says.
#[napi]
#[derive(Debug, Clone)]
pub struct Space {
    here: oleaph_driver::Space,
    answers: Answers,
}

#[napi]
impl Space {
    /// What it is called.
    #[napi(getter)]
    #[must_use]
    pub fn name(&self) -> String {
        self.here.name().to_owned()
    }

    /// The value `key` holds, or nothing.
    #[napi]
    pub fn get(&self, id: u32, key: &[u8]) {
        self.answers.answer(id, self.here.get(key));
    }

    /// The value `key` holds, after how much longer it is there, or nothing.
    #[napi]
    pub fn get_expiring(&self, id: u32, key: &[u8]) {
        self.answers.answer(id, self.here.get_expiring(key));
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    #[napi]
    pub fn get_many(&self, id: u32, keys: &[u8]) {
        self.answers.answer(id, self.here.get_many(keys));
    }

    /// The same, if a copy that is good is kept of each.
    #[napi]
    #[must_use]
    pub fn copies(&self, keys: &[u8]) -> Option<Buffer> {
        self.here.copies(keys).map(Buffer::from)
    }

    /// The same, by the copies that are good.
    #[napi]
    pub fn cached(&self, id: u32, keys: &[u8]) {
        self.answers.answer(id, self.here.cached(keys));
    }

    /// The entries the window of the frame `asked` asks for.
    #[napi]
    pub fn range(&self, id: u32, asked: &[u8]) {
        let stop = self.answers.stop_of(id);
        self.answers.answer(id, self.here.range(asked, stop));
    }

    /// The first of the entries [`Space::range`] reads, and the frame to
    /// ask for the next page with.
    #[napi]
    pub fn page(&self, id: u32, asked: &[u8]) {
        self.answers.answer(id, self.here.page(asked));
    }

    /// Applies the writes of the frame `writes`, all or none: what its adds
    /// came to, as a frame.
    #[napi]
    pub fn write(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.here.write(writes));
    }

    /// The space's graph, all of it.
    #[napi]
    #[must_use]
    pub fn graph(&self) -> Graph {
        Graph {
            graph: oleaph_driver::Graph::new(self.here.clone()),
            answers: self.answers.clone(),
        }
    }

    /// Questions to follow: none yet.
    #[napi]
    #[must_use]
    pub fn live(&self) -> Live {
        Live {
            live: oleaph_driver::Live::new(&self.here),
            answers: self.answers.clone(),
        }
    }

    /// A transaction of the space.
    #[napi]
    pub fn transact(&self, env: Env) -> napi::Result<Transaction> {
        let begun = self
            .here
            .transact()
            .map_err(|failure| thrown(&failure, env))?;
        Ok(Transaction {
            begun,
            answers: self.answers.clone(),
        })
    }

    /// What `key` holds, to write to it while it still does.
    #[napi]
    pub fn look<'env>(&self, env: &'env Env, key: &[u8]) -> napi::Result<PromiseRaw<'env, Look>> {
        let answers = self.answers.clone();
        promise(env, self.here.look(key), |seen| Look { seen, answers })
    }
}

/// A transaction under way: each call writes the frame `writes` first, and is
/// as `oleaph_driver::Transaction` says.
#[napi]
#[derive(Debug)]
pub struct Transaction {
    begun: oleaph_driver::Transaction,
    answers: Answers,
}

#[napi]
impl Transaction {
    /// The values the keys of the frame `keys` hold, as a frame.
    #[napi]
    pub fn get_many(&self, id: u32, writes: &[u8], keys: &[u8]) {
        self.answers.answer(id, self.begun.get_many(writes, keys));
    }

    /// The entries the window of the frame `asked` asks for.
    #[napi]
    pub fn range(&self, id: u32, writes: &[u8], asked: &[u8]) {
        self.answers.answer(id, self.begun.range(writes, asked));
    }

    /// What the statement of the frame `asked` comes to.
    #[napi]
    pub fn query(&self, id: u32, writes: &[u8], asked: &[u8]) {
        self.answers.answer(id, self.begun.query(writes, asked));
    }

    /// Commits all it wrote, or none.
    #[napi]
    pub fn commit(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.begun.commit(writes));
    }

    /// Ends it without a write: whether what it read stood at one moment.
    #[napi]
    pub fn verify(&self, id: u32) {
        self.answers.answer(id, self.begun.verify());
    }
}

/// The graph of a space: each call is as `oleaph_driver::Graph` says.
#[napi]
#[derive(Debug)]
pub struct Graph {
    graph: oleaph_driver::Graph,
    answers: Answers,
}

#[napi]
impl Graph {
    /// The same, as the user whose principal is `user` sees and changes it, or
    /// one who did not sign in.
    #[napi]
    pub fn for_user(&self, env: Env, user: Option<String>) -> napi::Result<Self> {
        let graph = self.graph.for_user(user.as_deref());
        Ok(Self {
            graph: graph.map_err(|failure| thrown(&failure, env))?,
            answers: self.answers.clone(),
        })
    }

    /// Questions to follow: none yet.
    #[napi]
    #[must_use]
    pub fn live(&self) -> Live {
        Live {
            live: oleaph_driver::Live::beside(&self.graph),
            answers: self.answers.clone(),
        }
    }

    /// What the statement of the frame `asked` comes to.
    #[napi]
    pub fn query(&self, id: u32, asked: &[u8]) {
        let stop = self.answers.stop_of(id);
        self.answers.answer(id, self.graph.query(asked, stop));
    }

    /// The rows of what the statement of the frame `asked` finds.
    #[napi]
    #[must_use]
    pub fn stream(&self, asked: &[u8]) -> Rows {
        Rows {
            rows: self.graph.stream(asked),
            answers: self.answers.clone(),
        }
    }

    /// The graph as it is now, for reads that agree with each other.
    #[napi]
    pub fn snapshot(&self, env: Env) -> napi::Result<Snapshot> {
        let then = self.graph.snapshot();
        Ok(Snapshot {
            then: then.map_err(|failure| thrown(&failure, env))?,
            answers: self.answers.clone(),
        })
    }
}

/// Some questions whose answers are told again when they change: each call is
/// as `oleaph_driver::Live` says.
#[napi]
#[derive(Debug)]
pub struct Live {
    live: oleaph_driver::Live,
    answers: Answers,
}

#[napi]
impl Live {
    /// Asks what the keys of the frame `keys` hold in `space`, too.
    #[napi]
    pub fn get_many(&self, env: Env, space: &Space, keys: &[u8]) -> napi::Result<()> {
        let asked = self.live.get_many(&space.here, keys);
        asked.map_err(|failure| thrown(&failure, env))
    }

    /// Asks for the entries of the window of the frame `asked` in `space`, too.
    #[napi]
    pub fn range(&self, env: Env, space: &Space, asked: &[u8]) -> napi::Result<()> {
        let asked = self.live.range(&space.here, asked);
        asked.map_err(|failure| thrown(&failure, env))
    }

    /// Asks what the statement of the frame `asked` finds in `graph`, too.
    #[napi]
    pub fn query(&self, env: Env, graph: &Graph, asked: &[u8]) -> napi::Result<()> {
        let asked = self.live.query(&graph.graph, asked);
        asked.map_err(|failure| thrown(&failure, env))
    }

    /// Those answers that are others than were told before, once there are any.
    #[napi]
    pub fn next(&self, id: u32) {
        let stop = self.answers.stop_of(id);
        self.answers.answer(id, self.live.next(stop));
    }

    /// Follows nothing any more.
    #[napi]
    pub fn close(&self) {
        self.live.close();
    }
}

/// The rows of an answer: each call is as `oleaph_driver::Rows` says.
#[napi]
#[derive(Debug)]
pub struct Rows {
    rows: oleaph_driver::Rows,
    answers: Answers,
}

#[napi]
impl Rows {
    /// The next page as a frame, or nothing after the last.
    #[napi]
    pub fn next(&self, id: u32) {
        let stop = self.answers.stop_of(id);
        self.answers.answer(id, self.rows.next(stop));
    }

    /// Reads nothing any more.
    #[napi]
    pub fn close(&self) {
        self.rows.close();
    }
}

/// The graph of a space as of one moment.
#[napi]
#[derive(Debug)]
pub struct Snapshot {
    then: oleaph_driver::Snapshot,
    answers: Answers,
}

#[napi]
impl Snapshot {
    /// What the statement of the frame `asked` finds.
    #[napi]
    pub fn query(&self, id: u32, asked: &[u8]) {
        let stop = self.answers.stop_of(id);
        self.answers.answer(id, self.then.query(asked, stop));
    }
}

/// What a key held as it was looked at.
#[napi]
#[derive(Debug)]
pub struct Look {
    seen: oleaph_driver::Look,
    answers: Answers,
}

#[napi]
impl Look {
    /// The value it held, or nothing.
    #[napi]
    pub fn held<'env>(&self, env: &'env Env) -> napi::Result<Option<BufferSlice<'env>>> {
        self.seen
            .held()
            .map(|value| BufferSlice::copy_from(env, value))
            .transpose()
    }

    /// Applies the writes of the frame `writes` if the key was
    /// not written since.
    #[napi]
    pub fn write(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.seen.write(writes));
    }
}
