//! A client, and what it is told in words.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Direct;
use oleaph_doors::{Amid, Ends, Load};
use oleaph_query::{Known, Queries};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults};
use oleaph_storage::{Span, WriteBatch};
use openraft_rt_sim::SimRuntime;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::pki_types::ServerName;

use super::super::{Databases, Meets, serve_one};
use crate::cancel::Running;
use crate::connection::Channels;
use crate::guard::Guard;
use crate::guests::Guests;
use crate::line::Duplex;
use crate::privacy::Privacy;

/// A simulated cluster, whose one space is the database `default`.
pub(super) struct Server {
    cluster: Cluster,
    known: Arc<Known>,
    running: Arc<Running>,
    channels: Arc<Channels>,
}

impl Server {
    /// Has someone who may do it do as `text` says in GQL.
    pub(super) async fn gql(&self, text: &str) {
        let queries = Queries::knowing(&self.cluster, Arc::clone(&self.known));
        let none = BTreeMap::new();
        let done = queries.gql(SpaceId::DEFAULT, text, &none);
        let _none = Box::pin(done).await.unwrap();
    }

    /// Has the space forget the keys with `part` in them.
    pub(super) async fn forget(&self, part: &str) {
        let direct = Direct::new(&self.cluster);
        let kept = direct.range(SpaceId::DEFAULT, &Span::FULL).await;
        let keys = kept.unwrap().into_iter().map(|(key, _)| key);
        let part = part.as_bytes();
        for key in keys.filter(|key| key.windows(part.len()).any(|here| here == part)) {
            let gone = WriteBatch::new().delete(key);
            let _at = direct.write(SpaceId::DEFAULT, gone).await.unwrap();
        }
    }
}

impl Databases for Server {
    type Shards = Cluster;

    fn shards(&self) -> &Cluster {
        &self.cluster
    }

    fn known(&self) -> &Arc<Known> {
        &self.known
    }

    fn channels(&self) -> &Arc<Channels> {
        &self.channels
    }

    async fn space(&self, name: &str) -> Option<SpaceId> {
        (name == "default").then_some(SpaceId::DEFAULT)
    }
}

/// Runs `test` over a server that holds nothing.
pub(super) fn over<F: Future<Output = ()>>(seed: u64, test: impl FnOnce(&'static Server) -> F) {
    over_known(seed, Known::nothing(), test);
}

/// The same, where `known` is what the server knows already.
pub(super) fn over_known<F: Future<Output = ()>>(
    seed: u64,
    known: Known,
    test: impl FnOnce(&'static Server) -> F,
) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        test(Box::leak(Box::new(Server {
            cluster,
            known: Arc::new(known),
            running: Arc::default(),
            channels: Arc::default(),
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

    /// A part of the rows of a `COPY`.
    pub(super) fn copied(self, rows: impl AsRef<[u8]>) -> Self {
        self.told(b'd', rows.as_ref())
    }

    /// Those were all.
    pub(super) fn copied_all(self) -> Self {
        self.told(b'c', &[])
    }

    /// They are not to be added, for the reason `why`.
    pub(super) fn copied_none(self, why: &str) -> Self {
        self.told(b'f', &texts(&[why]))
    }

    /// Runs `sql`, a `COPY`, with `rows` in one piece.
    pub(super) fn copy(self, sql: &str, rows: impl AsRef<[u8]>) -> Self {
        self.query(sql).copied(rows).copied_all()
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
    stream: Box<dyn Duplex>,
    /// What cancels what it runs.
    key: Vec<u8>,
}

/// Where every client is, and the server.
const ENDS: Ends = Ends {
    client: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)), 4000),
    server: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 5432),
};

impl Client {
    /// One that said nothing yet, to a server that lets anyone in.
    pub(super) fn dialed(server: &'static Server) -> Self {
        let guard = Guard::new(Guests::Anyone, None);
        Self::before(server, guard, Privacy::Open)
    }

    /// One that said nothing yet, before a `guard`.
    pub(super) fn before(server: &'static Server, guard: Guard, privacy: Privacy) -> Self {
        Self::counted(server, (guard, privacy), Load::from(None))
    }

    /// One that has begun, which has room as `load` says.
    pub(super) async fn within(server: &'static Server, load: Load) -> Self {
        let guard = Guard::new(Guests::Anyone, None);
        let mut client = Self::counted(server, (guard, Privacy::Open), load);
        let _welcome = client.begin(0, &[("user", "me")]).await;
        client
    }

    fn counted(server: &'static Server, met: (Guard, Privacy), load: Load) -> Self {
        let (guard, privacy) = met;
        // Less than what some answers take, which are sent as they are read.
        let (stream, far) = tokio::io::duplex(256);
        drop(SimRuntime::spawn(async move {
            let meets = Meets {
                network: None,
                load,
                amid: Amid::default(),
                databases: server,
                guard: &guard,
                running: &server.running,
                from: [192, 0, 2, 1].into(),
            };
            // What goes wrong here ends the connection, as the client sees.
            if let Ok(Some((line, connection))) =
                Box::pin(meets.begin(far, (privacy, Some(ENDS)))).await
            {
                Box::pin(serve_one(line, connection)).await.unwrap();
            }
        }));
        Self {
            stream: Box::new(stream),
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
        self.stream.flush().await.unwrap();
    }

    /// Encrypts what is said from here on, by `config`.
    pub(super) async fn encrypt(self, config: ClientConfig) -> std::io::Result<Self> {
        let name = ServerName::try_from("localhost").unwrap();
        let stream = TlsConnector::from(Arc::new(config)).connect(name, self.stream);
        let stream = SimRuntime::timeout(Duration::from_mins(1), stream).await;
        Ok(Self {
            stream: Box::new(stream.expect("the server answers")?),
            key: self.key,
        })
    }

    /// Gives `password`, as it was asked to.
    pub(super) async fn password(&mut self, password: &str) -> String {
        self.told(Asks::default().told(b'p', &texts(&[password])))
            .await
    }

    /// Sends the first message `code`, and begins with `settings` before it is
    /// told anything.
    pub(super) async fn first_two(&mut self, code: u32, settings: &[(&str, &str)]) {
        let both = [framed(&code.to_be_bytes()), beginning(0, settings)].concat();
        self.stream.write_all(&both).await.unwrap();
    }

    /// Begins with `settings`, by the `minor` version of the protocol.
    pub(super) async fn begin(&mut self, minor: u32, settings: &[(&str, &str)]) -> String {
        let message = beginning(minor, settings);
        self.stream.write_all(&message).await.unwrap();
        self.stream.flush().await.unwrap();
        self.until(b'Z').await
    }

    /// What stops what it runs.
    pub(super) fn key(&self) -> &[u8] {
        &self.key
    }

    /// Stops what the client with `key` runs.
    pub(super) async fn cancel(&mut self, key: &[u8]) {
        self.first(80_877_102, key).await;
        assert_eq!(self.until(b'Z').await, "left");
    }

    /// The next byte, which is a message by itself.
    pub(super) async fn byte(&mut self) -> u8 {
        soon(self.stream.read_u8()).await.unwrap()
    }

    pub(super) async fn send(&mut self, asks: Asks) {
        soon(self.stream.write_all(&asks.0)).await.unwrap();
        soon(self.stream.flush()).await.unwrap();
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

    /// The same of `asks` that the server may leave without hearing all of.
    pub(super) async fn told_amid(&mut self, asks: Asks) -> String {
        let _left = soon(self.stream.write_all(&asks.0)).await;
        self.until(b'Z').await
    }

    /// What it is told up to the message `tag`, or until the server leaves.
    pub(super) async fn until(&mut self, tag: u8) -> String {
        soon(self.heard(tag)).await
    }

    /// The rows that `sql`, a `COPY`, sends.
    pub(super) async fn rows(&mut self, sql: &str) -> Vec<u8> {
        self.send(Asks::default().query(sql)).await;
        let mut rows = Vec::new();
        loop {
            let (tag, body) = soon(self.message()).await.unwrap();
            match tag {
                b'd' => rows.extend(body),
                b'Z' => return rows,
                _ => {}
            }
        }
    }

    /// The fields of what `sql` fails with or has said, each after its letter,
    /// but for those that every error has.
    pub(super) async fn fields(&mut self, sql: &str) -> Vec<String> {
        self.fields_of(Asks::default().query(sql)).await
    }

    /// The same of `asks`, until the server waits.
    pub(super) async fn fields_of(&mut self, asks: Asks) -> Vec<String> {
        self.send(asks).await;
        let mut fields = Vec::new();
        loop {
            let (tag, body) = soon(self.message()).await.unwrap();
            let mut body = Body(&body);
            let common: &[u8] = if tag == b'E' { b"SVC" } else { b"SC" };
            match tag {
                b'E' | b'N' => {
                    let all = std::iter::from_fn(|| body.field());
                    let own = all.filter(|(letter, _)| !common.contains(letter));
                    fields
                        .extend(own.map(|(letter, said)| format!("{} {said}", char::from(letter))));
                }
                b'Z' => return fields,
                _ => {}
            }
        }
    }

    /// The next message, if the server is there still.
    async fn message(&mut self) -> std::io::Result<(u8, Vec<u8>)> {
        let tag = self.stream.read_u8().await?;
        let length = usize::try_from(self.stream.read_u32().await?).unwrap();
        let mut body = vec![0; length.saturating_sub(4)];
        let _length = self.stream.read_exact(&mut body).await?;
        Ok((tag, body))
    }

    async fn heard(&mut self, tag: u8) -> String {
        let mut told = Vec::new();
        loop {
            let Ok((next, body)) = self.message().await else {
                told.push("left".to_owned());
                break;
            };
            if next == b'K' {
                self.key.clone_from(&body);
            } else {
                told.push(said(next, &body));
            }
            // It waits for a password as well as for a statement.
            if next == tag || (tag == b'Z' && next == b'R' && body == [0, 0, 0, 3]) {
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
        b'R' => match body.long() {
            0 => "welcome".to_owned(),
            3 => "password".to_owned(),
            other => panic!("no way to say who one is {other}"),
        },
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
        b'G' | b'H' => {
            let way = if tag == b'G' { "in" } else { "out" };
            let format = body.byte();
            let formats: Vec<_> = (0..body.short()).map(|_| body.short()).collect();
            format!("{way} {format} {formats:?}")
        }
        b'd' => format!("{:?}", String::from_utf8_lossy(body.0)),
        b'c' => "all".to_owned(),
        b'I' => "empty".to_owned(),
        b's' => "more".to_owned(),
        b'E' | b'N' => {
            let mut fields = std::iter::from_fn(|| body.field());
            let (_, code) = fields.find(|(field, _)| *field == b'C').unwrap();
            let (_, said) = fields.next().unwrap();
            let kind = if tag == b'E' { "error" } else { "note" };
            // Where it was, if it says so.
            fields.find(|(field, _)| *field == b'W').map_or_else(
                || format!("{kind} {code}"),
                |(_, place)| format!("{kind} {code} \"{said}\" at {place}"),
            )
        }
        b'A' => {
            let _process = body.long();
            format!("hears {} {:?}", body.text(), body.text())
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

    /// The next field of an error with its letter, unless that was the last.
    fn field(&mut self) -> Option<(u8, String)> {
        let letter = self.byte();
        (letter != 0).then(|| (letter, self.text()))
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

/// The message that begins with `settings`, by the `minor` version of the
/// protocol.
fn beginning(minor: u32, settings: &[(&str, &str)]) -> Vec<u8> {
    let settings: Vec<&str> = settings.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let version = (3 << 16) | minor;
    framed(&[&version.to_be_bytes()[..], &texts(&settings), &[0]].concat())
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
