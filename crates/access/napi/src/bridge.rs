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

/// Joins the cluster at `url`, whose calls hand their answers to `take`.
///
/// It is joined as the client that holds `key`, or the secret in `key_dir`,
/// believing the charters in the files `charters`.
#[napi]
pub fn connect<'env>(
    env: &'env Env,
    url: Option<String>,
    key: Option<String>,
    key_dir: Option<String>,
    charters: Vec<String>,
    take: Function<'env, Buffer, ()>,
) -> napi::Result<PromiseRaw<'env, Cluster>> {
    let answers = Answers::to(&take)?;
    let key = GivenKey::new(key, key_dir.map(PathBuf::from));
    let charters = charters.into_iter().map(PathBuf::from).collect();
    let work = oleaph_driver::Cluster::join(url, key, charters);
    promise(env, work, |joined| Cluster { joined, answers })
}

/// The public key a node lets the client that holds `key`, or the secret in
/// `key_dir`, in by.
#[napi]
pub fn public_key(env: Env, key: Option<String>, key_dir: Option<String>) -> napi::Result<String> {
    let key = GivenKey::new(key, key_dir.map(PathBuf::from));
    key.public().map_err(|failure| thrown(&failure, env))
}

/// A key of a client, and its public half.
#[napi(object, object_from_js = false)]
#[derive(Debug)]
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
    /// The value `key` holds, or nothing.
    #[napi]
    pub fn get(&self, id: u32, key: &[u8]) {
        self.answers.answer(id, self.here.get(key));
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    #[napi]
    pub fn get_many(&self, id: u32, keys: &[u8]) {
        self.answers.answer(id, self.here.get_many(keys));
    }

    /// The entries the window of the frame `asked` asks for.
    #[napi]
    pub fn range(&self, id: u32, asked: &[u8]) {
        self.answers.answer(id, self.here.range(asked));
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

    /// What the statement of the frame `asked` comes to.
    #[napi]
    pub fn query(&self, id: u32, asked: &[u8]) {
        self.answers.answer(id, self.here.query(asked));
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
        self.answers.answer(id, self.then.query(asked));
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
