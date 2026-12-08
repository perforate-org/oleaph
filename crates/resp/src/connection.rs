//! One client's connection: the version of the protocol it speaks, its
//! name, and how each command it sends runs on the keys.

use std::borrow::Cow;
use std::collections::BTreeMap;

use oleaph_client::Next;
use oleaph_storage::WriteBatch;
use parking_lot::Mutex;

use crate::command::{Answer, Catalog, Command, Control, When};
use crate::frame;
use crate::keyspace::Keyspace;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

/// The most cursors a server keeps: past them, it forgets the oldest.
const MOST_CURSORS: usize = 1 << 16;

/// The most pages `KEYS` reads, about a gigabyte of keys and values:
/// past them it refuses, and the client should page with `SCAN`.
const MOST_PAGES: usize = 1 << 10;

/// The version of Redis this server answers as, for clients that choose
/// what to send by it.
const REDIS_VERSION: &str = "7.4.0";

/// Where each `SCAN` a server answered stands: the key the next page
/// starts at, by cursor. A scan may go on over any connection, as with
/// Redis, so the cursors belong to the server.
#[derive(Debug, Default)]
pub struct Cursors {
    held: Mutex<Held>,
}

#[derive(Debug, Default)]
struct Held {
    /// The last cursor given.
    last: u64,
    starts: BTreeMap<u64, Vec<u8>>,
}

impl Cursors {
    /// A cursor for a scan that goes on at `start`.
    fn keep(&self, start: Vec<u8>) -> u64 {
        let mut held = self.held.lock();
        // Zero starts a scan, so it is never given.
        held.last = held.last.checked_add(1).unwrap_or(1);
        let cursor = held.last;
        let _replaced = held.starts.insert(cursor, start);
        if held.starts.len() > MOST_CURSORS {
            let _forgotten = held.starts.pop_first();
        }
        cursor
    }

    /// Where the scan `cursor` names goes on, if this server gave it and
    /// still holds it.
    fn start(&self, cursor: u64) -> Option<Vec<u8>> {
        if cursor == 0 {
            return Some(Vec::new());
        }
        self.held.lock().starts.get(&cursor).cloned()
    }
}

/// Whether a connection goes on after a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum After {
    /// It reads the next request.
    Open,
    /// It closes, once the reply is sent.
    Close,
}

/// One client's connection to the keys `K`.
#[derive(Debug)]
pub struct Connection<'server, K> {
    keyspace: &'server K,
    cursors: &'server Cursors,
    id: u64,
    protocol: Protocol,
    name: Option<Vec<u8>>,
}

impl<'server, K: Keyspace> Connection<'server, K> {
    /// The connection numbered `id` to `keyspace`, whose scans are held
    /// in `cursors`. It speaks RESP2 until `HELLO 3`.
    #[must_use]
    pub const fn new(keyspace: &'server K, cursors: &'server Cursors, id: u64) -> Self {
        Self {
            keyspace,
            cursors,
            id,
            protocol: Protocol::Resp2,
            name: None,
        }
    }

    /// The version of the protocol it speaks.
    #[must_use]
    pub const fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// Runs `command`: its reply, and whether the connection goes on.
    pub async fn run(&mut self, command: Command) -> (Reply, After) {
        let reply = match command {
            Command::Control(Control::Quit) => return (Reply::OK, After::Close),
            Command::Control(control) => Ok(self.control(control)),
            Command::Get(key) => self.get(&key).await,
            Command::Set {
                key,
                value,
                when,
                answer,
            } => self.set(&key, value, when, answer).await,
            Command::SetNx(key, value) => self.set_nx(&key, value).await,
            Command::GetDel(key) => self.get_del(&key).await,
            Command::Del(keys) => self.del(&keys).await,
            Command::Exists(keys) => self.exists(&keys).await,
            Command::MGet(keys) => self.mget(&keys).await,
            Command::MSet(pairs) => self.mset(pairs).await,
            Command::IncrBy(key, by) => self.incr_by(&key, by).await,
            Command::Append(key, value) => self.append(&key, &value).await,
            Command::Strlen(key) => self.strlen(&key).await,
            Command::Type(key) => self.kind(&key).await,
            Command::Scan {
                cursor,
                pattern,
                kind,
            } => self.scan(cursor, pattern.as_ref(), kind.as_deref()).await,
            Command::Keys(pattern) => self.keys(&pattern).await,
        };
        (reply.unwrap_or_else(Reply::from), After::Open)
    }

    /// Runs a command about the connection or the server, which touches
    /// no key.
    fn control(&mut self, control: Control) -> Reply {
        match control {
            Control::Ping(None) => Reply::Status(Cow::Borrowed("PONG")),
            Control::Ping(Some(message)) | Control::Echo(message) => Reply::Bulk(message),
            Control::Hello { protocol, name } => {
                if let Some(protocol) = protocol {
                    self.protocol = protocol;
                }
                if name.is_some() {
                    self.name = name;
                }
                self.hello()
            }
            Control::Auth => Refusal::Password.into(),
            Control::Select(0) | Control::SetInfo | Control::Quit => Reply::OK,
            Control::Select(_) => Refusal::Database.into(),
            Control::Reset => {
                self.protocol = Protocol::Resp2;
                self.name = None;
                Reply::Status(Cow::Borrowed("RESET"))
            }
            Control::SetName(name) => {
                self.name = Some(name);
                Reply::OK
            }
            Control::GetName => Reply::value(self.name.clone()),
            Control::ClientId => Reply::Integer(i64::try_from(self.id).unwrap_or(i64::MAX)),
            Control::Catalog(Catalog::List) => Reply::Array(Vec::new()),
            Control::Catalog(Catalog::Count) => Reply::Integer(0),
            Control::Catalog(Catalog::Docs) | Control::ConfigGet => Reply::Map(Vec::new()),
            Control::Info => Reply::text(&format!(
                "# Server\r\nredis_version:{REDIS_VERSION}\r\nserver_name:oleaph\r\nredis_mode:standalone\r\n"
            )),
        }
    }

    /// What `HELLO` answers: who the server is, and how the connection
    /// speaks to it.
    fn hello(&self) -> Reply {
        let id = i64::try_from(self.id).unwrap_or(i64::MAX);
        Reply::Map(vec![
            (Reply::text("server"), Reply::text("oleaph")),
            (Reply::text("version"), Reply::text(REDIS_VERSION)),
            (Reply::text("proto"), Reply::Integer(self.protocol.number())),
            (Reply::text("id"), Reply::Integer(id)),
            (Reply::text("mode"), Reply::text("standalone")),
            (Reply::text("role"), Reply::text("master")),
            (Reply::text("modules"), Reply::Array(Vec::new())),
        ])
    }

    async fn get(&self, key: &[u8]) -> Result<Reply, Refusal> {
        Ok(Reply::value(self.keyspace.get(key).await?))
    }

    async fn set(
        &self,
        key: &[u8],
        value: Vec<u8>,
        when: When,
        answer: Answer,
    ) -> Result<Reply, Refusal> {
        if (when, answer) == (When::Always, Answer::Done) {
            self.keyspace
                .write(WriteBatch::new().put(key, value))
                .await?;
            return Ok(Reply::OK);
        }
        let reply = self
            .keyspace
            .change(key, |old| {
                let writes = match when {
                    When::Always => true,
                    When::Absent => old.is_none(),
                    When::Present => old.is_some(),
                };
                let next = if writes {
                    Next::Put(value.clone())
                } else {
                    Next::Keep
                };
                let reply = match (answer, writes) {
                    (Answer::Old, _) => Reply::value(old.map(<[u8]>::to_vec)),
                    (Answer::Done, true) => Reply::OK,
                    (Answer::Done, false) => Reply::Nil,
                };
                (next, reply)
            })
            .await?;
        Ok(reply)
    }

    async fn set_nx(&self, key: &[u8], value: Vec<u8>) -> Result<Reply, Refusal> {
        let reply = self
            .keyspace
            .change(key, |old| match old {
                None => (Next::Put(value.clone()), Reply::Integer(1)),
                Some(_) => (Next::Keep, Reply::Integer(0)),
            })
            .await?;
        Ok(reply)
    }

    async fn get_del(&self, key: &[u8]) -> Result<Reply, Refusal> {
        let old = self
            .keyspace
            .change(key, |old| {
                let next = old.map_or(Next::Keep, |_| Next::Delete);
                (next, old.map(<[u8]>::to_vec))
            })
            .await?;
        Ok(Reply::value(old))
    }

    async fn del(&self, keys: &[Vec<u8>]) -> Result<Reply, Refusal> {
        let mut removed = 0_usize;
        for key in keys {
            let gone = self
                .keyspace
                .change(key, |old| match old {
                    Some(_) => (Next::Delete, 1),
                    None => (Next::Keep, 0),
                })
                .await?;
            removed = removed.saturating_add(gone);
        }
        Ok(Reply::count(removed))
    }

    async fn exists(&self, keys: &[Vec<u8>]) -> Result<Reply, Refusal> {
        let values = self.keyspace.get_all(keys).await?;
        Ok(Reply::count(values.iter().flatten().count()))
    }

    async fn mget(&self, keys: &[Vec<u8>]) -> Result<Reply, Refusal> {
        let values = self.keyspace.get_all(keys).await?;
        Ok(Reply::Array(values.into_iter().map(Reply::value).collect()))
    }

    async fn mset(&self, pairs: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Reply, Refusal> {
        let batch = pairs
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key, value)
            });
        self.keyspace.write(batch).await?;
        Ok(Reply::OK)
    }

    async fn incr_by(&self, key: &[u8], by: i64) -> Result<Reply, Refusal> {
        self.keyspace
            .change(key, |old| {
                let sum = old
                    .map_or(Some(0), stored_integer)
                    .ok_or(Refusal::NotInteger)
                    .and_then(|old| old.checked_add(by).ok_or(Refusal::Overflow));
                match sum {
                    Ok(sum) => (
                        Next::Put(sum.to_string().into_bytes()),
                        Ok(Reply::Integer(sum)),
                    ),
                    Err(refusal) => (Next::Keep, Err(refusal)),
                }
            })
            .await?
    }

    async fn append(&self, key: &[u8], value: &[u8]) -> Result<Reply, Refusal> {
        let length = self
            .keyspace
            .change(key, |old| {
                let joined = [old.unwrap_or_default(), value].concat();
                let length = joined.len();
                (Next::Put(joined), length)
            })
            .await?;
        Ok(Reply::count(length))
    }

    async fn strlen(&self, key: &[u8]) -> Result<Reply, Refusal> {
        let value = self.keyspace.get(key).await?;
        Ok(Reply::count(value.map_or(0, |value| value.len())))
    }

    async fn kind(&self, key: &[u8]) -> Result<Reply, Refusal> {
        let kind = match self.keyspace.get(key).await? {
            Some(_) => "string",
            None => "none",
        };
        Ok(Reply::Status(Cow::Borrowed(kind)))
    }

    async fn scan(
        &self,
        cursor: u64,
        pattern: Option<&Pattern>,
        kind: Option<&[u8]>,
    ) -> Result<Reply, Refusal> {
        let start = self.cursors.start(cursor).ok_or(Refusal::Cursor)?;
        let (entries, next) = self.keyspace.page(&start).await?.into_parts();
        // Every key is a string.
        let strings = kind.is_none_or(|kind| kind.eq_ignore_ascii_case(b"string"));
        let keys = entries
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| strings && pattern.is_none_or(|pattern| pattern.matches(key)))
            .map(Reply::Bulk)
            .collect();
        let next = next.map_or(0, |next| self.cursors.keep(next));
        Ok(Reply::Array(vec![
            Reply::text(&next.to_string()),
            Reply::Array(keys),
        ]))
    }

    async fn keys(&self, pattern: &Pattern) -> Result<Reply, Refusal> {
        let mut keys = Vec::new();
        let mut start = Vec::new();
        for _ in 0..MOST_PAGES {
            let (entries, next) = self.keyspace.page(&start).await?.into_parts();
            keys.extend(
                entries
                    .into_iter()
                    .map(|(key, _)| key)
                    .filter(|key| pattern.matches(key))
                    .map(Reply::Bulk),
            );
            let Some(next) = next else {
                return Ok(Reply::Array(keys));
            };
            start = next;
        }
        Err(Refusal::TooManyKeys(MOST_PAGES))
    }
}

/// The integer a key holds, as Redis reads one: decimal, with no sign
/// but `-`, no leading zeros, and no spaces.
fn stored_integer(value: &[u8]) -> Option<i64> {
    let digits = value.strip_prefix(b"-").unwrap_or(value);
    match digits {
        [b'0'] if digits.len() == value.len() => Some(0),
        [b'1'..=b'9', ..] => frame::number(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
