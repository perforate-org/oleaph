//! A daemon's program that calls apps of its space.

use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lenticel_core::{
    AmbiguousPolicy, CursorAdvance, Draft, Generation, InputPos, OpenedTurn, PlotStore as _,
    TurnCommit, TurnId, TurnOrigin, TurnTrigger,
};
use lenticel_http::{Destination, Destinations, EffectPort, PortEvent, TurnEffects};
use oleaph_lenticel::OleaphPlot;
use oleaph_storage::{Command, Install, Language};
use oleaph_wasm::{Limits, Wasm};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Cluster, OneShard};

/// An app with an HTTP handler, which counts.
const SITE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../procedures/wasm/tests/web-guest.wasm"
));

/// An app with procedures alone.
const SHOP: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../procedures/wasm/tests/guest.wasm"
));

/// A shard that has both apps.
pub(super) fn cluster() -> Cluster {
    let wasm = Arc::new(Wasm::new(Limits::default()).unwrap());
    let _already = oleaph_storage::interpret_with(Language::Wasm, wasm);
    let cluster = Cluster::new();
    for (app, body) in [("site", SITE), ("shop", SHOP)] {
        let install = Install::App {
            app: app.parse().unwrap(),
            body: body.to_vec(),
        };
        let _installed = cluster.shard.apply(Command::Install(install)).unwrap();
    }
    let _synced = cluster.shard.apply(Command::Tick).unwrap();
    cluster
}

/// A runner of the daemon `bot`, whose program is the test.
struct Runner {
    plot: OleaphPlot<OneShard>,
    generation: Generation,
    port: EffectPort,
    address: String,
}

impl Runner {
    async fn start(cluster: &Cluster) -> Self {
        let mut plot = cluster.plot("bot");
        let generation = plot.claim().unwrap().generation();
        let destinations =
            ["site", "shop", "none"]
                .iter()
                .fold(Destinations::new(), |destinations, app| {
                    let service = Arc::new(plot.app(app.parse().unwrap()));
                    destinations.with(&format!("{app}.internal"), Destination::here(service))
                });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        Self {
            plot,
            generation,
            port: EffectPort::new(generation, listener, destinations).unwrap(),
            address,
        }
    }

    /// Begins the turn after `at`.
    fn begin(&mut self, at: InputPos) -> OpenedTurn {
        let trigger = TurnTrigger::Internal(at.get().to_be_bytes().to_vec());
        let opened = self.plot.open_turn(self.generation, at, trigger).unwrap();
        let policy = AmbiguousPolicy::RetrySend;
        self.port
            .begin(TurnEffects::new(self.generation, &opened, policy));
        opened
    }

    /// Ends the turn after `at`.
    fn end(&mut self, at: InputPos) {
        let consumed = self.port.end().unwrap();
        let next = InputPos::new(at.get().checked_add(1).unwrap());
        let advance = CursorAdvance::try_new(at, next).unwrap();
        let draft = Draft::new();
        let turn = TurnId::new(NonZeroU64::new(next.get()).unwrap());
        let commit = TurnCommit::new(self.generation, turn, advance, TurnOrigin::Internal, &draft);
        self.plot
            .commit_turn(&commit.with_consumed(&consumed))
            .unwrap();
    }

    /// Does what `event` of the port asks.
    fn handle(&mut self, event: PortEvent) {
        let poll = self.port.handle(&mut self.plot, event).unwrap();
        assert!(poll.is_none(), "no app is polled");
    }

    /// The status of the response to `request`, and its body.
    async fn ask(&mut self, request: &str) -> (u16, String) {
        let response = exchange(self.address.clone(), request.to_owned());
        tokio::pin!(response);
        loop {
            tokio::select! {
                answered = &mut response => return answered,
                event = self.port.next() => self.handle(event.unwrap()),
            }
        }
    }

    /// Sends `request`, and dies once the app replied, before it kept that.
    async fn dies_after(mut self, request: &str) {
        let _response = tokio::spawn(exchange(self.address.clone(), request.to_owned()));
        let sent = self.port.next().await.unwrap();
        self.handle(sent);
        let _replied = self.port.next().await.unwrap();
    }
}

/// The request of `method` for `path` of `app`, with `more` headers and body.
fn request(method: &str, (app, path): (&str, &str), more: &str) -> String {
    let end = if more.contains("\r\n\r\n") {
        ""
    } else {
        "\r\n"
    };
    format!("{method} {path} HTTP/1.1\r\nhost: {app}.internal\r\n{more}{end}")
}

/// Adds one to the count of `site`, which it replies.
fn count() -> String {
    request("POST", ("site", "/count"), "")
}

/// Asks at `address`: the status of the response, and its body.
async fn exchange(address: String, request: String) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    loop {
        let whole = text.split_once("\r\n\r\n").and_then(|(head, body)| {
            let head = head.to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse().unwrap());
            let status = head.split(' ').nth(1).unwrap().parse().unwrap();
            (body.len() >= length).then(|| (status, body.to_owned()))
        });
        if let Some(whole) = whole {
            return whole;
        }
        let mut buffer = [0; 4096];
        let read = stream.read(&mut buffer).await.unwrap();
        assert_ne!(read, 0, "cut off after {text:?}");
        text.push_str(std::str::from_utf8(buffer.get(..read).unwrap()).unwrap());
    }
}

fn ok(body: &str) -> (u16, String) {
    (200, body.to_owned())
}

//= docs/daemons.md#calling-an-app
//# The app does not run it a second time: the program gets the first reply.
#[test]
fn a_call_whose_reply_the_runner_took_with_it_runs_once() {
    let cluster = cluster();
    cluster.runtime.handle().clone().block_on(async {
        let mut first = Runner::start(&cluster).await;
        let _opened = first.begin(InputPos::ZERO);
        assert_eq!(first.ask(&count()).await, ok("1"));
        assert_eq!(first.ask(&count()).await, ok("2"), "each is one of its own");
        first.dies_after(&count()).await;

        let mut second = Runner::start(&cluster).await;
        assert_eq!(second.begin(InputPos::ZERO).attempts(), 2, "the same turn");
        for told in ["1", "2", "3"] {
            assert_eq!(second.ask(&count()).await, ok(told));
        }
        let read = request("GET", ("site", "/count"), "");
        assert_eq!(second.ask(&read).await, ok("3"), "it did not run again");
        second.end(InputPos::ZERO);

        let next = InputPos::new(1);
        assert_eq!(second.begin(next).attempts(), 1);
        assert_eq!(second.ask(&count()).await, ok("4"), "another turn");
    });
}

#[test]
fn a_turn_calls_apps_once_no_power_loss_undoes_that_it_began() {
    let cluster = cluster();
    let ticks = || cluster.shard.ticks.load(Ordering::Relaxed);
    cluster.runtime.handle().clone().block_on(async {
        let mut runner = Runner::start(&cluster).await;
        let _opened = runner.begin(InputPos::ZERO);
        let before = ticks();
        cluster.shard.idle.store(1, Ordering::Relaxed);
        assert_eq!(runner.ask(&count()).await, ok("1"), "after another try");
        assert_eq!(runner.ask(&count()).await, ok("2"));
        assert_eq!(ticks(), before + 1, "it waited for the disks once");
        runner.end(InputPos::ZERO);

        let _next = runner.begin(InputPos::new(1));
        assert_eq!(runner.ask(&count()).await, ok("3"));
        assert_eq!(ticks(), before + 2, "another turn");
    });
}

#[test]
fn a_call_whose_answer_is_lost_is_made_again_only_with_a_number() {
    let cluster = cluster();
    cluster.runtime.handle().clone().block_on(async {
        let mut runner = Runner::start(&cluster).await;
        cluster.shard.lose_answers_of_apps(1);
        let (status, _) = runner.ask(&count()).await;
        assert_eq!(status, 504, "outside of turns nobody knows");
        let read = request("GET", ("site", "/count"), "");
        cluster.shard.lose_answers_of_apps(1);
        assert_eq!(runner.ask(&read).await, ok("1"), "to read again is safe");

        let _opened = runner.begin(InputPos::ZERO);
        cluster.shard.lose_answers_of_apps(2);
        assert_eq!(runner.ask(&count()).await, ok("2"));
        assert_eq!(runner.ask(&read).await, ok("2"), "it ran once");
    });
}

#[test]
fn a_daemon_made_again_is_another_one() {
    let cluster = cluster();
    cluster.runtime.handle().clone().block_on(async {
        for told in ["1", "2"] {
            let mut runner = Runner::start(&cluster).await;
            let _opened = runner.begin(InputPos::ZERO);
            assert_eq!(runner.ask(&count()).await, ok(told), "its first turn");

            cluster.shard.delete_all(b"{bot}");
            cluster.pass(Duration::from_millis(1));
        }
    });
}

//= docs/daemons.md#calling-an-app
//# The app sees which daemon called
#[test]
fn a_request_reaches_an_app_as_over_http() {
    let cluster = cluster();
    cluster.runtime.handle().clone().block_on(async {
        let mut runner = Runner::start(&cluster).await;
        let _opened = runner.begin(InputPos::ZERO);
        let large = "a".repeat((2 << 20) + 1);
        let large = format!("content-length: {}\r\n\r\n{large}", large.len());
        let events = "content-type: application/websocket-events\r\n";
        for (asked, status, body) in [
            (request("GET", ("site", "/"), ""), 200, "hello"),
            (
                request("GET", ("site", "/caller"), ""),
                200,
                "Daemon(\"bot\")",
            ),
            (request("GET", ("site", "/nowhere"), ""), 404, ""),
            (request("POST", ("shop", "/add?key=n&arg=5"), ""), 200, "5"),
            (request("GET", ("shop", "/caller"), ""), 200, "daemon bot"),
        ] {
            assert_eq!(
                runner.ask(&asked).await,
                (status, body.to_owned()),
                "{asked}"
            );
        }
        for (asked, status) in [
            (request("POST", ("site", "/count"), &large), 413),
            (request("POST", ("site", "/count"), events), 403),
            (request("GET", ("shop", "/a/b"), ""), 404),
            (request("GET", ("none", "/"), ""), 404),
        ] {
            assert_eq!(runner.ask(&asked).await.0, status);
        }
    });
}
