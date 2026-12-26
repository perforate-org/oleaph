//! A provider of storage, as its server is asked: one that runs Curio.

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, LOCATION, RANGE};
use hyper::{Method, Request, StatusCode};
use oleaph_fetch::{Answer, Fetcher};
use serde_json::{Value as Json, json};

use crate::piece::PieceCid;
use crate::refusal::why;
use crate::signing::{Address, hex};

/// How often it is asked again about a set or a piece that it does not know.
const TRIES: usize = 60;

/// How long to wait before that: it looks at what the chain did only now and
/// then.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 10_000 });

/// The server of a provider.
#[derive(Debug)]
pub(crate) struct Provider {
    fetcher: Arc<Fetcher>,
    /// Where it is, with no `/` at the end.
    url: String,
}

/// What a provider said it would have the chain do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent(String);

/// What became of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It is not known yet.
    Open,
    /// The chain did it.
    Done,
    /// The chain refused.
    Refused,
}

/// Which bytes of a piece are meant: from where on, and how many.
pub(crate) type Span = (u64, u64);

impl Provider {
    /// The one whose server is at `url`.
    pub(crate) const fn new(fetcher: Arc<Fetcher>, url: String) -> Self {
        Self { fetcher, url }
    }

    /// Where `piece` is.
    pub(crate) fn place(&self, piece: &PieceCid) -> String {
        format!("{}/piece/{piece}", self.url)
    }

    /// Hands it `bytes`, which are `piece`. It keeps them for some days unless
    /// they are [added](Self::add) to a set.
    pub(crate) fn park(&self, piece: &PieceCid, bytes: &Bytes) -> io::Result<()> {
        let begun = self.told((Method::POST, "/pdp/piece/uploads"), &Bytes::new())?;
        let upload = location(&begun).ok_or_else(|| self.failed("no place to upload to"))?;
        let sent = self.ask((Method::PUT, &upload), bytes, None)?;
        // One whose answer was lost is sent again. That all of it arrived is
        // checked by the next request.
        if sent.status() != StatusCode::CONFLICT {
            let _sent = self.accepted(sent)?;
        }
        let whole = json!({ "pieceCid": piece.to_string(), "read": "public" });
        let _parked = self.told((Method::POST, &upload), &body(&whole))?;
        Ok(())
    }

    /// Has it add `pieces`, which it was handed, to the set `set`, as `permit`
    /// lets it.
    pub(crate) fn add(&self, set: u64, pieces: &[PieceCid], permit: &[u8]) -> io::Result<Sent> {
        let asked = json!({ "pieces": named(pieces), "extraData": hex(permit) });
        let path = format!("/pdp/data-sets/{set}/pieces");
        self.sent(&self.noted((Method::POST, &path), &body(&asked))?)
    }

    /// Has it make a set of `pieces`, which `service` keeps the record of, as
    /// `permit` lets it.
    pub(crate) fn create(
        &self,
        service: Address,
        pieces: &[PieceCid],
        permit: &[u8],
    ) -> io::Result<Sent> {
        let asked = json!({
            "recordKeeper": service.to_string(),
            "pieces": named(pieces),
            "extraData": hex(permit),
        });
        let path = "/pdp/data-sets/create-and-add";
        self.sent(&self.told((Method::POST, path), &body(&asked))?)
    }

    /// Has it remove the pieces numbered `pieces` from the set `set`, as
    /// `permit` lets it.
    pub(crate) fn remove(&self, set: u64, pieces: &[u64], permit: &[u8]) -> io::Result<()> {
        let Some(first) = pieces.first() else {
            return Ok(());
        };
        let path = format!("/pdp/data-sets/{set}/pieces/{first}");
        let asked = json!({ "pieceIds": pieces, "extraData": hex(permit) });
        let _sent = self.noted((Method::DELETE, &path), &body(&asked))?;
        Ok(())
    }

    /// What became of `sent`.
    pub(crate) fn outcome(&self, sent: &Sent) -> io::Result<Outcome> {
        let answer = self.ask((Method::GET, &sent.0), &Bytes::new(), None)?;
        // It may not have noted yet what it said.
        if answer.status() == StatusCode::NOT_FOUND {
            return Ok(Outcome::Open);
        }
        let answer: Json = serde_json::from_slice(self.accepted(answer)?.body())
            .map_err(|error| self.failed(&error.to_string()))?;
        let landed = answer.get("addMessageOk").or_else(|| answer.get("ok"));
        Ok(match landed.and_then(Json::as_bool) {
            Some(true) => Outcome::Done,
            Some(false) => Outcome::Refused,
            None => Outcome::Open,
        })
    }

    /// The bytes of `piece`, if it has it: those of `span`, or as many of them
    /// as there are, or all.
    pub(crate) fn read(&self, piece: &PieceCid, span: Option<Span>) -> io::Result<Option<Vec<u8>>> {
        let range = span.map(|(start, len)| {
            let last = start.saturating_add(len).saturating_sub(1);
            format!("bytes={start}-{last}")
        });
        let ask = |path: &str| self.ask((Method::GET, path), &Bytes::new(), range.as_deref());
        let mut answer = ask(&format!("/piece/{piece}"))?;
        if answer.status().is_redirection() {
            let there = location(&answer).ok_or_else(|| self.failed("it is nowhere"))?;
            answer = ask(&there)?;
        }
        match (answer.status(), span) {
            (StatusCode::PARTIAL_CONTENT, Some(_)) | (StatusCode::OK, None) => {
                Ok(Some(answer.into_body()))
            }
            // It ends before.
            (StatusCode::RANGE_NOT_SATISFIABLE, Some(_)) => Ok(Some(Vec::new())),
            (StatusCode::NOT_FOUND, _) => Ok(None),
            (StatusCode::OK, Some(_)) => Err(self.failed("it knows no ranges")),
            _ => Err(self.refused(&answer)),
        }
    }

    /// What it sent to the chain, as `answer` says.
    fn sent(&self, answer: &Answer) -> io::Result<Sent> {
        let there = location(answer).ok_or_else(|| self.failed("no word of what it sent"))?;
        Ok(Sent(there))
    }

    /// What it answers to `what`, which it must do, about a set or pieces that
    /// the chain knows. It may take some minutes to know them too.
    fn noted(&self, (method, path): (Method, &str), body: &Bytes) -> io::Result<Answer> {
        let asked = || self.ask((method.clone(), path), body, None);
        let mut answer = asked()?;
        for _ in 0..TRIES {
            if answer.status() != StatusCode::NOT_FOUND {
                break;
            }
            thread::sleep(PAUSE);
            answer = asked()?;
        }
        self.accepted(answer)
    }

    /// What it answers to `what`, which it must do.
    fn told(&self, what: (Method, &str), body: &Bytes) -> io::Result<Answer> {
        self.accepted(self.ask(what, body, None)?)
    }

    fn accepted(&self, answer: Answer) -> io::Result<Answer> {
        if answer.status().is_success() {
            Ok(answer)
        } else {
            Err(self.refused(&answer))
        }
    }

    fn ask(
        &self,
        (method, path): (Method, &str),
        body: &Bytes,
        range: Option<&str>,
    ) -> io::Result<Answer> {
        // The bytes of a piece are all that is put.
        let kind = match method {
            Method::PUT => "application/octet-stream",
            _ => "application/json",
        };
        let answer = self.fetcher.ask(|| {
            let mut asked = Request::builder()
                .method(method.clone())
                .uri(format!("{}{path}", self.url));
            if !body.is_empty() {
                asked = asked.header(CONTENT_TYPE, kind);
            }
            if let Some(range) = range {
                asked = asked.header(RANGE, range);
            }
            asked.body(body.clone()).map_err(io::Error::other)
        });
        answer.map_err(|error| self.failed(&format!("{method} {path}: {error}")))
    }

    fn refused(&self, answer: &Answer) -> io::Error {
        let said = String::from_utf8_lossy(answer.body());
        let short: String = said.trim().chars().take(300).collect();
        let short = format!("{} {short}", answer.status());
        self.failed(&match why(&said) {
            Some(why) => format!("{why} ({short})"),
            None => short,
        })
    }

    fn failed(&self, why: &str) -> io::Error {
        io::Error::other(format!("{}: {why}", self.url))
    }
}

/// Where `answer` points to, on the same server.
fn location(answer: &Answer) -> Option<String> {
    let there = answer.headers().get(LOCATION)?.to_str().ok()?;
    there.starts_with('/').then(|| there.to_owned())
}

/// `json` as a request carries it.
fn body(json: &Json) -> Bytes {
    Bytes::from(json.to_string())
}

/// `pieces` as the server is told of them, each made of itself alone.
fn named(pieces: &[PieceCid]) -> Vec<Json> {
    let named = pieces.iter().map(|piece| {
        let piece = piece.to_string();
        json!({ "pieceCid": piece, "subPieces": [{ "subPieceCid": piece }] })
    });
    named.collect()
}
