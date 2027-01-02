//! `EVAL`, `EVALSHA` and `SCRIPT`: Lua scripts, run where their keys are
//! as the shard applies them.
//!
//! A call carries its script's digest alone. When the shard holds no
//! body of that digest, the gateway sends the call again with the body,
//! which the shard then keeps: the body of `EVAL`, or one the server
//! keeps from an `EVAL` or `SCRIPT LOAD` before.

mod bodies;
mod function;

use std::sync::Arc;

use oleaph_client::Error;
use oleaph_storage::{Abort, Access, Call, Digest};
use parking_lot::Mutex;

use self::bodies::Bodies;
use super::run::{Fetch, Miss};
use super::unexpected;
use crate::command::Eval;
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// The scripts a server keeps, by digest, to send a shard that holds
/// none of them, and the libraries of functions it read last.
#[derive(Debug, Default)]
pub(super) struct Scripts {
    bodies: Mutex<Bodies>,
    libraries: function::Libraries,
}

impl Scripts {
    /// Keeps `body`: its digest.
    fn keep(&self, body: &[u8]) -> Digest {
        let digest = Digest::of(body);
        self.bodies.lock().keep(digest, Arc::from(body));
        digest
    }

    /// The body of `digest`, if it is kept.
    fn body(&self, digest: Digest) -> Option<Arc<[u8]>> {
        self.bodies.lock().get(digest)
    }

    /// Runs `eval` on the keys of `fetch`, those of database `number`, once
    /// `routed` finds the keys of a script's names on one shard.
    pub(super) async fn eval(
        &self,
        (fetch, number): (&mut Fetch<'_, impl Keyspace>, u32),
        eval: Eval,
        routed: impl Fn(&[Vec<u8>]) -> Result<(), Refusal>,
    ) -> Result<Reply, Refusal> {
        match eval {
            Eval::Body {
                body,
                keys,
                args,
                access,
            } => {
                routed(&keys)?;
                let digest = self.keep(&body);
                let made = Call::new(digest, keys, args).with_access(access);
                call(fetch, made, Some(Arc::from(body))).await
            }
            Eval::Digest {
                digest,
                keys,
                args,
                access,
            } => {
                let digest = digest.ok_or(Refusal::NoScript)?;
                routed(&keys)?;
                let made = Call::new(digest, keys, args).with_access(access);
                call(fetch, made, self.body(digest)).await
            }
            Eval::Load(body) => Ok(Reply::Bulk(self.keep(&body).hex().into_bytes())),
            Eval::Exists(digests) => Ok(Reply::Array(
                digests
                    .into_iter()
                    .map(|digest| {
                        let kept = digest.and_then(|digest| self.body(digest));
                        Reply::Integer(i64::from(kept.is_some()))
                    })
                    .collect(),
            )),
            Eval::Flush => {
                // Those of others go too.
                fetch.may(Access::Write)?;
                *self.bodies.lock() = Bodies::default();
                Ok(Reply::OK)
            }
            Eval::Function(function) => self.libraries.run((fetch, number), function, routed).await,
        }
    }
}

/// Runs `call` on the keys of `fetch`, and again with `body` when the shard holds
/// none of its digest.
async fn call(
    fetch: &mut Fetch<'_, impl Keyspace>,
    call: Call,
    body: Option<Arc<[u8]>>,
) -> Result<Reply, Refusal> {
    let replied = match fetch.call(call.clone()).await {
        Err(Miss::Failed(Error::Refused(Abort::Unscripted))) => {
            let body = body.ok_or(Refusal::NoScript)?;
            fetch.call(call.with_body(body.to_vec())).await
        }
        other => other,
    };
    match replied {
        Ok(reply) => Reply::decode(&reply).ok_or_else(|| unexpected(None)),
        Err(Miss::Failed(Error::Refused(Abort::Unscripted))) => Err(Refusal::NoScript),
        Err(Miss::Failed(Error::Refused(Abort::Undeclared(_)))) => Err(Refusal::Undeclared),
        Err(Miss::Failed(Error::Refused(Abort::Uninterpreted))) => Err(Refusal::NoLua),
        // Keys on several shards are no more than another error here.
        Err(Miss::Failed(error)) => Err(error.into()),
        Err(miss) => Err(miss.into()),
    }
}

#[cfg(test)]
mod tests;
