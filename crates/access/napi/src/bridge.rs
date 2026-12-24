//! What JavaScript sees: a cluster joined, its namespaces, and what a key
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
use oleaph_driver::Failure;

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
    let charters = charters.into_iter().map(PathBuf::from).collect();
    let work = oleaph_driver::Cluster::join(dir.into(), peers, charters);
    promise(env, work, |joined| Cluster { joined, answers })
}

/// The public key a node lets the client whose secret is in `dir` in by.
#[napi]
pub fn client_key(env: Env, dir: String) -> napi::Result<String> {
    oleaph_driver::client_key(dir.as_ref()).map_err(|failure| thrown(&failure, env))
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
    /// The namespace named `name`.
    #[napi]
    pub fn namespace<'env>(
        &self,
        env: &'env Env,
        name: String,
    ) -> napi::Result<PromiseRaw<'env, Namespace>> {
        let answers = self.answers.clone();
        promise(env, self.joined.namespace(name), |here| Namespace {
            here,
            answers,
        })
    }

    /// Leaves the cluster once what is under way is done.
    #[napi]
    pub fn close(&self) {
        let _was_joined = self.joined.leave();
    }
}

/// A namespace of a cluster joined, whose keys and values are bytes: each
/// call is as `oleaph_driver::Namespace` says.
#[napi]
#[derive(Debug, Clone)]
pub struct Namespace {
    here: oleaph_driver::Namespace,
    answers: Answers,
}

#[napi]
impl Namespace {
    /// The value `key` holds, or nothing.
    #[napi]
    pub fn get(&self, id: u32, key: &[u8]) {
        self.answers.answer(id, self.here.get(key));
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    #[napi]
    pub fn get_all(&self, id: u32, keys: &[u8]) {
        self.answers.answer(id, self.here.get_all(keys));
    }

    /// The entries from `start` on, before `end` if there is one.
    #[napi]
    pub fn range(&self, id: u32, start: &[u8], end: Option<&[u8]>) {
        self.answers.answer(id, self.here.range(start, end));
    }

    /// The first of the entries [`Namespace::range`] reads, and where the
    /// next page starts.
    #[napi]
    pub fn page(&self, id: u32, start: &[u8], end: Option<&[u8]>) {
        self.answers.answer(id, self.here.page(start, end));
    }

    /// Applies the puts and removes of the frame `writes`, all or none.
    #[napi]
    pub fn write(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.here.write(writes));
    }

    /// Applies the writes of the frame `writes` on their one shard, if
    /// their conditions hold.
    #[napi]
    pub fn run(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.here.run(writes));
    }

    /// What the graph read of the frame `read` finds.
    #[napi]
    pub fn read_graph(&self, id: u32, read: &[u8]) {
        self.answers.answer(id, self.here.read_graph(read));
    }

    /// What the graph change of the frame `change` did.
    #[napi]
    pub fn change_graph(&self, id: u32, change: &[u8]) {
        self.answers.answer(id, self.here.change_graph(change));
    }

    /// Adds the node the frame `node` asks for.
    #[napi]
    pub fn add_node(&self, id: u32, node: &[u8]) {
        self.answers.answer(id, self.here.add_node(node));
    }

    /// What the query of the frame `asked` answers.
    #[napi]
    pub fn query(&self, id: u32, asked: &[u8]) {
        self.answers.answer(id, self.here.query(asked));
    }

    /// Calls the label of the frame `named` what it says.
    #[napi]
    pub fn name_label(&self, id: u32, named: &[u8]) {
        self.answers.answer(id, self.here.name_label(named));
    }

    /// The graph as it is now, for reads that agree with each other.
    #[napi]
    pub fn snapshot(&self, env: Env) -> napi::Result<Snapshot> {
        let then = self
            .here
            .snapshot()
            .map_err(|failure| thrown(&failure, env))?;
        Ok(Snapshot {
            then,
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

/// The graph of a namespace as of one moment.
#[napi]
#[derive(Debug)]
pub struct Snapshot {
    then: oleaph_driver::Snapshot,
    answers: Answers,
}

#[napi]
impl Snapshot {
    /// What each graph read of the frame `reads` finds, in their order.
    #[napi]
    pub fn read(&self, id: u32, reads: &[u8]) {
        self.answers.answer(id, self.then.read(reads));
    }

    /// The nodes the walk of the frame `walk` comes to.
    #[napi]
    pub fn follow(&self, id: u32, walk: &[u8]) {
        self.answers.answer(id, self.then.follow(walk));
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

    /// Applies the writes of the frame `writes` as [`Namespace::run`]
    /// does, if the key was not written since.
    #[napi]
    pub fn run(&self, id: u32, writes: &[u8]) {
        self.answers.answer(id, self.seen.run(writes));
    }
}
