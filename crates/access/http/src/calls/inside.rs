//! An app, asked with a client that is at hand, and no server between.
//!
//! Whoever runs beside a node, or is a client itself, reaches the same
//! handler as over HTTP, with the same requests, and is answered alike.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use http_body_util::BodyExt as _;
use hyper::body::Bytes;
use hyper::header::{HOST, HeaderMap};
use hyper::http::request::Parts;
use hyper::{Method, Request, Response};
use oleaph_client::{Direct, Error, Faced, Shards};
use oleaph_edge::{Unread, target_of};
use oleaph_objects::Keys;
use oleaph_shard::SpaceId;
use oleaph_storage::{Access, AppName, Call, Digest, Face, Interpreted, RequestHead, Shown};
use oleaph_web::{Mounted, Unasked, asked, proven};
use parking_lot::Mutex;

use crate::answer::Answer;
use crate::asked::numbered::numbered;
use crate::fetched::sent;
use crate::signed::{Signer, valued};
use crate::socket;

/// How long a member takes a request that reads, once it is signed.
const LASTS: Duration = Duration::from_secs(60);

/// The host at which a program finds `app` of the space called `space`, or of
/// its own space when it names none.
///
/// No name server knows one that ends so: requests to it never leave the
/// machine.
#[must_use]
pub fn inside_host(app: &AppName, space: Option<&str>) -> String {
    let place = space.map_or_else(|| app.to_string(), |space| format!("{app}.{space}"));
    format!("{place}.oleaph.internal")
}

/// An app of a space, as a client asks it.
///
/// It is mounted at `/`, as at an origin of its own. One without a handler
/// has its procedures there: `/<procedure>`, with the keys and arguments as
/// below `/<space>/<app>` of a server.
#[derive(Debug)]
pub struct Inside<S> {
    shards: Arc<S>,
    space: SpaceId,
    app: AppName,
    signs: Option<Signs>,
    /// How the version last asked meets the web, by the digest of its body.
    faces: Mutex<Option<(Digest, Face)>>,
}

/// Who signs what is asked of a space called so.
#[derive(Debug)]
struct Signs {
    space: Box<str>,
    signer: Signer,
}

impl<S: Shards + Send + Sync + 'static> Inside<S> {
    /// `app` of `space`, which `shards` reaches.
    #[must_use]
    pub const fn new(shards: Arc<S>, space: SpaceId, app: AppName) -> Self {
        Self {
            shards,
            space,
            app,
            signs: None,
            faces: Mutex::new(None),
        }
    }

    /// The same of a Byzantine fault tolerant space, which is called `space`:
    /// each call that only reads carries a request that `signer` signed, as
    /// its members believe no one else about who asks.
    ///
    /// A call that may write carries none. The client signs what it hands
    /// the members.
    #[must_use]
    pub fn signing(mut self, space: &str, signer: Signer) -> Self {
        self.signs = Some(Signs {
            space: space.into(),
            signer,
        });
        self
    }

    /// The response to `request`, once `run` ran the call that it asks for.
    ///
    /// The call is of nobody, unless [`Inside::signing`] says who signs it or
    /// `run` who makes it.
    pub async fn ask<Ran>(
        &self,
        request: Request<Bytes>,
        run: impl FnOnce(Call) -> Ran + Send,
    ) -> Response<Bytes>
    where
        Ran: Future<Output = Result<Interpreted, Error>> + Send,
    {
        let answer = self.answer(request, run).await;
        let (parts, body) = answer.into_response().into_parts();
        let Ok(body) = body.collect().await;
        Response::from_parts(parts, body.to_bytes())
    }

    async fn answer<Ran>(
        &self,
        request: Request<Bytes>,
        run: impl FnOnce(Call) -> Ran + Send,
    ) -> Answer
    where
        Ran: Future<Output = Result<Interpreted, Error>> + Send,
    {
        let faced = match self.faced().await {
            Ok(faced) => faced,
            Err(error) => return Answer::of((None, Err(error))),
        };
        let (parts, body) = request.into_parts();
        let most = faced.bodies().request();
        if body.len() > most {
            return Answer::unread(Unread::TooLong(most));
        }
        let target = target_of(&parts.uri);
        if faced.face() != Face::Handler {
            // Whatever the space is called: this one is asked.
            let target = format!("/-/{}{target}", self.app);
            let asked = asked(parts.method.as_str(), &target, body.clone().into());
            let call = asked.and_then(|(_, call)| self.signed(call, (&parts, &body), faced.face()));
            return match call {
                Ok(call) => {
                    let call = numbered(call, SystemTime::now());
                    Answer::of((call.request(), run(call).await))
                }
                Err(unasked) => Answer::unasked(unasked),
            };
        }
        if socket::claims_events(&parts.headers) {
            return Answer::claimed_events();
        }
        let head = (&parts.method, &parts.headers);
        let call = visit(&self.app, target, head, body.clone());
        let call = call.and_then(|call| self.signed(call, (&parts, &body), Face::Handler));
        let answer = match call {
            Ok(call) => {
                let call = numbered(call, SystemTime::now());
                Answer::visited((call.request(), run(call).await))
            }
            Err(unasked) => return Answer::unasked(unasked),
        };
        let objects = Keys::of(&*self.shards, self.space);
        let whose = (objects, &self.app, SystemTime::now());
        sent(whose, (&parts.method, &parts.headers), answer).await
    }

    /// `call`, which the request of `parts` with `body` asks for of the app,
    /// which meets the web as `face`: with the request signed, if someone
    /// signs what it asks and it only reads.
    fn signed(
        &self,
        call: Call,
        (parts, body): (&Parts, &Bytes),
        face: Face,
    ) -> Result<Call, Unasked> {
        let Some(signs) = &self.signs else {
            return Ok(call);
        };
        if call.access() != Access::Read {
            return Ok(call);
        }
        let target = target_of(&parts.uri);
        let target = if face == Face::Handler {
            target.to_owned()
        } else {
            format!("/{}/{}{target}", signs.space, self.app)
        };
        let host = inside_host(&self.app, Some(&signs.space));
        let covered = parts.headers.keys().filter(|name| **name != HOST);
        let head = RequestHead::new(
            (parts.method.as_str(), &host, &target),
            valued(&parts.headers, covered),
            self.shards.now().after(LASTS),
        );
        let request = signs.signer.sign(head, body);
        let request = request.map_err(|_| Unasked::Malformed)?;
        proven(
            request,
            body,
            (&signs.space, &self.app.clone().into()),
            face,
        )
    }

    /// How the app meets the web. The body of a digest never changes, so its
    /// shards are asked only about one that is new here.
    async fn faced(&self) -> Result<Faced, Error> {
        let installed = self.shards.installed(self.space, &self.app);
        if let Some((editions, allowance)) = installed
            && let Some((digest, face)) = *self.faces.lock()
            && editions.shown(None) == Some(digest)
        {
            return Ok(Faced::new(face, allowance.bodies()));
        }
        let shown = Shown::from(self.app.clone());
        let (digest, faced) = Direct::new(&*self.shards).face(self.space, &shown).await?;
        *self.faces.lock() = Some((digest, faced.face()));
        Ok(faced)
    }
}

/// The call of the handler of `app` with a request of `head` for `target`,
/// with `body`.
fn visit(
    app: &AppName,
    target: &str,
    (method, headers): (&Method, &HeaderMap),
    body: Bytes,
) -> Result<Call, Unasked> {
    let headers = headers
        .iter()
        .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()));
    let shown = app.clone().into();
    Mounted::hosted(target).visit(shown, method.as_str(), headers, body.into())
}

#[cfg(test)]
mod tests;
