//! Oleaph DB's client as WebAssembly, for programs and pages that speak no more
//! than HTTP.
//!
//! It is the Rust client, which checks itself what the members of a committee
//! sign: what it asks goes to them by letters that any node passes on
//! ([`oleaph_js::Post`]). JavaScript asks it in the bytes that it also asks a
//! node in (`napi/ts/http`), and is answered in the same: frames of
//! [`oleaph_driver::put_answer`] for the call `0`. What fails without one
//! throws such a frame.

#![cfg(target_arch = "wasm32")]
#![expect(
    missing_debug_implementations,
    reason = "JavaScript alone holds what is bound here"
)]
#![expect(
    clippy::future_not_send,
    reason = "what JavaScript gives stays on its one thread"
)]

use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::{Either, select};
use js_sys::{Function, Promise, Uint8Array};
use oleaph_driver::acts::{Asked, Flow, Question};
use oleaph_driver::{Answer, Cluster, Failure, Graph, Live, Space, Transaction, put_answer};
use oleaph_js::Post;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen_futures::JsFuture;

/// Someone who did not sign in, as a program says it for whom it asks.
const NOBODY: &str = "nobody";

fn framed(answer: Answer) -> Vec<u8> {
    let mut frame = Vec::new();
    put_answer(&mut frame, 0, answer);
    frame
}

fn thrown(failure: Failure) -> Uint8Array {
    Uint8Array::from(&framed(Err(failure))[..])
}

/// What `work` answers, as a frame, unless `stopped` resolves before: who asked
/// does not wait any more then.
async fn unless(stopped: Promise, work: impl Future<Output = Answer>) -> Vec<u8> {
    let work = std::pin::pin!(work);
    match select(work, JsFuture::from(stopped)).await {
        Either::Left((answer, _)) => framed(answer),
        Either::Right(_) => framed(Err(Failure::invalid(&"the call was stopped"))),
    }
}

/// A client.
#[wasm_bindgen]
pub struct Client {
    cluster: Cluster,
}

#[wasm_bindgen]
impl Client {
    /// One that holds `key`, whose letters `post` takes to a node. It believes
    /// the committees of `charters`, and those that they lead to, alone.
    ///
    /// # Errors
    ///
    /// When the key or a charter does not read.
    pub async fn connect(
        post: Function,
        key: String,
        charters: Vec<String>,
    ) -> Result<Self, Uint8Array> {
        let post = Arc::new(Post::new(post));
        let cluster = Cluster::by_letters(post, &key, &charters).await;
        let cluster = cluster.map_err(thrown)?;
        Ok(Self { cluster })
    }

    /// The space named `space` and its graph, asked as the user whose principal
    /// is `user`, or as the program.
    ///
    /// # Errors
    ///
    /// When no charter leads to such a space, or `user` is no principal.
    pub async fn reach(&self, space: String, user: Option<String>) -> Result<Reached, Uint8Array> {
        let graph = graph(&self.cluster, &space, user.as_deref()).await;
        let graph = graph.map_err(thrown)?;
        Ok(Reached { graph })
    }

    /// The answers to the questions of `asked`, which are told again as they
    /// change.
    ///
    /// # Errors
    ///
    /// When `asked` does not read, or as [`Self::reach`].
    pub async fn live(&self, asked: Vec<u8>) -> Result<Flowing, Uint8Array> {
        let flow = followed(&self.cluster, &asked).await.map_err(thrown)?;
        Ok(Flowing::from(flow))
    }
}

/// The graph of the space named `space`, for `user`, or the program if there is
/// none.
async fn graph(cluster: &Cluster, space: &str, user: Option<&str>) -> Result<Graph, Failure> {
    let graph = Graph::new(cluster.space(Some(space.to_owned())).await?);
    match user {
        None => Ok(graph),
        Some(NOBODY) => graph.for_user(None),
        user => graph.for_user(user),
    }
}

async fn followed(cluster: &Cluster, asked: &[u8]) -> Result<Flow, Failure> {
    let mut live = None;
    for question in Question::all(usize::MAX, asked)? {
        let (space, user) = question.whose();
        let graph = graph(cluster, space, user).await?;
        question.follow(live.get_or_insert_with(|| Live::beside(&graph)), &graph)?;
    }
    let live = live.ok_or_else(|| Failure::invalid(&"nothing was asked"))?;
    Ok(Flow::Live(live))
}

/// A space that was found, as whoever it is asked for.
#[wasm_bindgen]
pub struct Reached {
    graph: Graph,
}

#[wasm_bindgen]
impl Reached {
    /// What it answers the act named `act` with `body`.
    pub async fn ask(&self, act: String, body: Vec<u8>, stopped: Promise) -> Vec<u8> {
        match act.parse() {
            Ok(Asked::Once(act)) => unless(stopped, act.answer(self.graph.clone(), body)).await,
            Ok(_) => framed(Err(Failure::invalid(&"it is answered bit by bit"))),
            Err(unheard) => framed(Err(Failure::invalid(&unheard))),
        }
    }

    /// The rows that `asked` asks its graph for.
    #[must_use]
    pub fn rows(&self, asked: &[u8]) -> Flowing {
        Flowing::from(Flow::Rows(self.graph.stream(asked)))
    }

    /// A transaction of the space.
    ///
    /// # Errors
    ///
    /// When it is asked for a user.
    pub fn transact(&self) -> Result<Begun, Uint8Array> {
        let begun = self.graph.whole().and_then(Space::transact);
        let transaction = begun.map_err(thrown)?;
        Ok(Begun { transaction })
    }
}

/// An answer that comes bit by bit, until it is closed.
#[wasm_bindgen]
pub struct Flowing {
    flow: RefCell<Option<Flow>>,
}

impl From<Flow> for Flowing {
    fn from(flow: Flow) -> Self {
        let flow = RefCell::new(Some(flow));
        Self { flow }
    }
}

#[wasm_bindgen]
impl Flowing {
    /// The next of it: nothing after the last.
    pub async fn next(&self, stopped: Promise) -> Vec<u8> {
        let coming = self.flow.borrow().as_ref().map(Flow::next);
        match coming {
            Some(coming) => unless(stopped, coming).await,
            None => framed(Ok(None)),
        }
    }

    /// Ends what it reads and follows, once no call waits for more of it.
    pub fn close(&self) {
        drop(self.flow.take());
    }
}

/// A transaction. One that is freed before it commits wrote nothing.
#[wasm_bindgen]
pub struct Begun {
    transaction: Transaction,
}

#[wasm_bindgen]
impl Begun {
    /// The answer to the call that `message` is, for its number.
    pub async fn ask(&self, message: Vec<u8>) -> Vec<u8> {
        let (id, answer) = match self.transaction.asked(&message) {
            Ok((id, coming)) => (id, coming.await),
            Err(error) => (0, Err(Failure::invalid(&error))),
        };
        let mut frame = Vec::new();
        put_answer(&mut frame, id, answer);
        frame
    }
}
