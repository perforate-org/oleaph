//! A client, and what it is told in words.

use std::sync::Arc;
use std::time::Duration;

use oleaph_query::Known;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults};
use openraft_rt_sim::SimRuntime;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

use super::super::{Databases, answer};
use crate::cancel::Running;

/// A simulated cluster, whose one namespace is the database `default`.
pub(super) struct Server {
    cluster: Cluster,
    known: Arc<Known>,
    running: Arc<Running>,
}

impl Databases for Server {
    type Shards = Cluster;

    fn shards(&self) -> &Cluster {
        &self.cluster
    }

    fn known(&self) -> &Arc<Known> {
        &self.known
    }

    async fn namespace(&self, name: &str) -> Option<NamespaceId> {
        (name == "default").then_some(NamespaceId::DEFAULT)
    }
}

/// Runs `test` over a server that holds nothing.
pub(super) fn over<F: Future<Output = ()>>(seed: u64, test: impl FnOnce(&'static Server) -> F) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        test(Box::leak(Box::new(Server {
            cluster,
            known: Arc::new(Known::nothing()),
            running: Arc::default(),
        })))
        .await;
    });
}

/// Messages of a client that waits for none of them, in one piece.
#[derive(Default)]
pub(super) struct Asks(Vec<u8>);

impl Asks {
    fn told(mut self, tag: u8, body: &[u8]) -> Self {
        self.0.push(tag);
        self.0.extend(framed(body));
        self
    }

    pub(super) fn query(self, sql: &str) -> Self {
        self.told(b'Q', &texts(&[sql]))
    }

    /// Prepares `sql` as `name`, with parameters of the types `oids`.
    pub(super) fn parse(self, name: &str, sql: &str, oids: &[u32]) -> Self {
        let mut body = texts(&[name, sql]);
        body.extend(short(oids.len()));
        body.extend(oids.iter().flat_map(|oid| oid.to_be_bytes()));
        self.told(b'P', &body)
    }

    /// Has the first of `portal`, a portal, be the second, a statement, with
    /// `values`, as texts.
    pub(super) fn bind(self, portal: (&str, &str), values: &[Option<&str>]) -> Self {
        let mut body = texts(&<[&str; 2]>::from(portal));
        body.extend(short(0));
        body.extend(short(values.len()));
        for value in values {
            match value {
                None => body.extend([0xFF; 4]),
                Some(text) => {
                    body.extend(u32::try_from(text.len()).unwrap().to_be_bytes());
                    body.extend(text.as_bytes());
                }
            }
        }
        body.extend(short(0));
        self.told(b'B', &body)
    }

    /// Asks what `kept` is: `S` and a statement, or `P` and a portal.
    pub(super) fn describe(self, kept: &str) -> Self {
        self.told(b'D', &texts(&[kept]))
    }

    pub(super) fn close(self, kept: &str) -> Self {
        self.told(b'C', &texts(&[kept]))
    }

    pub(super) fn execute(self, portal: &str, limit: u32) -> Self {
        let body = [texts(&[portal]), limit.to_be_bytes().to_vec()].concat();
        self.told(b'E', &body)
    }

    pub(super) fn flush(self) -> Self {
        self.told(b'H', &[])
    }

    pub(super) fn sync(self) -> Self {
        self.told(b'S', &[])
    }

    /// A message that is none.
    pub(super) fn garbage(self) -> Self {
        self.told(b'E', &[])
    }

    /// Prepares `sql`, binds it to `values` and runs it.
    pub(super) fn run(self, sql: &str, values: &[Option<&str>]) -> Self {
        self.parse("", sql, &[])
            .bind(("", ""), values)
            .execute("", 0)
    }
}

/// The connection of a client.
pub(super) struct Client {
    stream: DuplexStream,
    /// What cancels what it runs.
    key: Vec<u8>,
}

impl Client {
    /// One that said nothing yet.
    pub(super) fn dialed(server: &'static Server) -> Self {
        // Less than what some answers take, which are sent as they are read.
        let (stream, far) = tokio::io::duplex(256);
        drop(SimRuntime::spawn(async move {
            Box::pin(answer(far, server, &server.running))
                .await
                .unwrap();
        }));
        Self {
            stream,
            key: Vec::new(),
        }
    }

    /// One that has begun.
    pub(super) async fn of(server: &'static Server) -> Self {
        let mut client = Self::dialed(server);
        let told = client.begin(0, &[("user", "me")]).await;
        assert!(told.starts_with("welcome, "), "{told}");
        client
    }

    /// Sends the first message `code`, and `body` after it.
    pub(super) async fn first(&mut self, code: u32, body: &[u8]) {
        let body = [&code.to_be_bytes(), body].concat();
        self.stream.write_all(&framed(&body)).await.unwrap();
    }

    /// Begins with `settings`, by the `minor` version of the protocol.
    pub(super) async fn begin(&mut self, minor: u32, settings: &[(&str, &str)]) -> String {
        let settings: Vec<&str> = settings.iter().flat_map(|(a, b)| [*a, *b]).collect();
        let body = [texts(&settings), vec![0]].concat();
        self.first((3 << 16) | minor, &body).await;
        self.until(b'Z').await
    }

    /// Stops what `other` runs.
    pub(super) async fn cancel(&mut self, other: &Self) {
        self.first(80_877_102, &other.key).await;
        assert_eq!(self.until(b'Z').await, "left");
    }

    /// The next byte, which is a message by itself.
    pub(super) async fn byte(&mut self) -> u8 {
        soon(self.stream.read_u8()).await.unwrap()
    }

    pub(super) async fn send(&mut self, asks: Asks) {
        soon(self.stream.write_all(&asks.0)).await.unwrap();
    }

    /// What it is told of `sql`.
    pub(super) async fn sql(&mut self, sql: &str) -> String {
        self.told(Asks::default().query(sql)).await
    }

    /// What it is told of `asks` until the server waits.
    pub(super) async fn told(&mut self, asks: Asks) -> String {
        self.send(asks).await;
        self.until(b'Z').await
    }

    /// What it is told up to the message `tag`, or until the server leaves.
    pub(super) async fn until(&mut self, tag: u8) -> String {
        soon(self.heard(tag)).await
    }

    async fn heard(&mut self, tag: u8) -> String {
        let mut told = Vec::new();
        loop {
            let Ok(next) = self.stream.read_u8().await else {
                told.push("left".to_owned());
                break;
            };
            let length = usize::try_from(self.stream.read_u32().await.unwrap()).unwrap();
            let mut body = vec![0; length.saturating_sub(4)];
            let _length = self.stream.read_exact(&mut body).await.unwrap();
            if next == b'K' {
                self.key.clone_from(&body);
            } else {
                told.push(said(next, &body));
            }
            if next == tag {
                break;
            }
        }
        told.join(", ")
    }
}

/// What `answer` gives, which must not take long: a server that forgets to
/// answer fails the test, rather than keep it waiting for good.
async fn soon<T>(answer: impl Future<Output = T> + Send) -> T {
    let answer = SimRuntime::timeout(Duration::from_mins(1), answer).await;
    answer.expect("the server answers")
}

/// The message `tag` in words.
fn said(tag: u8, body: &[u8]) -> String {
    let mut body = Body(body);
    match tag {
        b'R' => "welcome".to_owned(),
        b'v' => {
            let (minor, count) = (body.long(), body.long());
            let unknown: Vec<String> = (0..count).map(|_| body.text()).collect();
            format!("only 3.{minor} without {}", unknown.join(" "))
        }
        b'S' => format!("{} = {}", body.text(), body.text()),
        b'1' => "parsed".to_owned(),
        b'2' => "bound".to_owned(),
        b'3' => "closed".to_owned(),
        b't' => {
            let oids: Vec<String> = (0..body.short()).map(|_| body.long().to_string()).collect();
            format!("takes [{}]", oids.join(" "))
        }
        b'T' => {
            let columns: Vec<String> = (0..body.short()).map(|_| body.column()).collect();
            format!("gives [{}]", columns.join(" "))
        }
        b'n' => "gives nothing".to_owned(),
        b'D' => {
            let values: Vec<String> = (0..body.short()).map(|_| body.value()).collect();
            format!("({})", values.join(" "))
        }
        b'C' => body.text(),
        b'I' => "empty".to_owned(),
        b's' => "more".to_owned(),
        b'E' | b'N' => {
            let mut fields = std::iter::from_fn(|| Some((body.byte(), body.text())));
            let (_, code) = fields.find(|(field, _)| *field == b'C').unwrap();
            let is_error = tag == b'E';
            format!("{} {code}", if is_error { "error" } else { "note" })
        }
        b'Z' => match body.byte() {
            b'I' => "idle".to_owned(),
            b'T' => "within".to_owned(),
            b'E' => "failed".to_owned(),
            other => panic!("no state {other}"),
        },
        other => panic!("no message {other}"),
    }
}

struct Body<'a>(&'a [u8]);

impl Body<'_> {
    fn byte(&mut self) -> u8 {
        let (byte, rest) = self.0.split_first().unwrap();
        self.0 = rest;
        *byte
    }

    fn short(&mut self) -> u16 {
        let (number, rest) = self.0.split_first_chunk().unwrap();
        self.0 = rest;
        u16::from_be_bytes(*number)
    }

    fn long(&mut self) -> u32 {
        let (number, rest) = self.0.split_first_chunk().unwrap();
        self.0 = rest;
        u32::from_be_bytes(*number)
    }

    fn text(&mut self) -> String {
        let end = self.0.iter().position(|byte| *byte == 0).unwrap();
        let (text, rest) = self.0.split_at(end);
        self.0 = &rest[1..];
        String::from_utf8(text.to_vec()).unwrap()
    }

    /// The name of a column and the OID of its type.
    fn column(&mut self) -> String {
        let name = self.text();
        let _table = (self.long(), self.short());
        let oid = self.long();
        let _size = self.short();
        let precision = self.long();
        let _format = self.short();
        if precision == u32::MAX {
            format!("{name}:{oid}")
        } else {
            format!("{name}:{oid}({precision})")
        }
    }

    /// A value as its text, `-` for NULL.
    fn value(&mut self) -> String {
        let length = self.long();
        if length == u32::MAX {
            return "-".to_owned();
        }
        let (value, rest) = self.0.split_at(usize::try_from(length).unwrap());
        self.0 = rest;
        String::from_utf8(value.to_vec()).unwrap()
    }
}

fn framed(body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len().saturating_add(4)).unwrap();
    [&length.to_be_bytes(), body].concat()
}

fn texts(texts: &[&str]) -> Vec<u8> {
    texts
        .iter()
        .flat_map(|text| text.bytes().chain([0]))
        .collect()
}

fn short(count: usize) -> [u8; 2] {
    u16::try_from(count).unwrap().to_be_bytes()
}
