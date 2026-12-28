//! A resident program as a group of processes, which Unix ends whole.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use lenticel_core::AmbiguousPolicy;
use lenticel_core::Board;
use lenticel_http::Destination;
use lenticel_runner::{
    Discord, Hooks, Platform, Program, Quiet, Slack, Stopped, Telegram, Twitch, TwitchCredentials,
    Worker, keep,
};
use oleaph_client::{Client, Shards as _, Signer};
use oleaph_join::resolve;
use oleaph_lenticel::{Abroad, OleaphBoard, OleaphLease, OleaphPlot, Secret};
use oleaph_meta::{Assurance, SpaceName};
use oleaph_net::{Endpoint, Quic, Wall};
use tokio::io::AsyncWriteExt as _;
use tokio::runtime::Handle;
use tokio::signal::ctrl_c;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::filter::LevelFilter;

use crate::NodeError;
use crate::args::platform::{self, Platform as Named, Work};
use crate::args::{Callee, Resident};
use crate::client::look;

/// How a runner reaches the cluster.
type Joined = Client<Quic, Wall>;

/// How long after a daemon's last sign of life another may take its place.
const LEASE: Duration = Duration::from_secs(6);

/// Runs a resident program whenever no other process runs it, until a
/// signal asks this one to end.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such CFT
/// space, a token cannot be read, or the program cannot go on
/// without its operator.
pub async fn run(resident: &Resident) -> Result<(), NodeError> {
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .with_writer(std::io::stderr)
        .init();
    let joining = resident.joining();
    let hooks = Hooks::unpack(&joining.entry().dir().join("lenticel"))?;
    let (command, args) = resident.program();
    let mut program = args.iter().fold(Program::new(command), Program::arg);
    let redis = resident
        .redis()
        .map(std::net::TcpListener::bind)
        .transpose()?;
    if let Some(listener) = &redis {
        // Its scripts run here, on what the open turn wrote.
        crate::speak_lua();
        program = program.env("REDIS_URL", format!("redis://{}", listener.local_addr()?));
    }
    let (endpoint, client) = joining.entry().join().await?;
    let space = resolve(&client, joining.space()).await?;
    if client.assurance(space) != Some(Assurance::Cft) {
        return Err(NodeError::Untrusting(joining.space().clone()));
    }
    let (shards, runtime) = (Arc::new(client), Handle::current());
    let name = resident.daemon();
    let board = OleaphBoard::new(Arc::clone(&shards), space, name, runtime.clone());
    let lease = OleaphLease::new(Arc::clone(&shards), space, name, runtime.clone());
    let mut plot = OleaphPlot::new(Arc::clone(&shards), space, name, runtime).claimed_with(&lease);
    if let Some(listener) = redis {
        plot = plot.with_redis(listener);
    }
    let abroad = abroad(resident, &endpoint, &plot).await?;
    let program = program.hooked(&hooks)?;
    let worker = match resident.work() {
        Work::Events(platform) => Worker::new(program, connected(platform, board)?),
        Work::Both(platform) => Worker::new(program, connected(platform, board)?).with_jobs(),
        Work::Requests => Worker::new(program, Quiet::new(secret(&plot).await?.as_str())),
    }
    // Discord knows a second message by its nonce, and its other
    // requests change nothing the second time. Slack and Telegram
    // post a message twice, which is better than a program that no longer
    // answers.
    .on_ambiguity(AmbiguousPolicy::RetrySend);
    let worker = resident.apps().fold(worker, |worker, callee| {
        let app = callee.app().clone();
        let called = match callee.space().and_then(|other| abroad.get(other)) {
            Some(other) => plot.app_abroad(other, app),
            None => plot.app(app),
        };
        worker.with_service(&callee.host(), Destination::here(Arc::new(called)))
    });
    let mut ended = signal(SignalKind::terminate())?;
    let asked = async {
        tokio::select! {
            _ = ended.recv() => {}
            _ = ctrl_c() => {}
            // Which versions of the apps the space runs changes meanwhile.
            () = look(&shards, |_| {}) => {}
        }
    };
    let stopped = keep(&mut plot, &worker, lease, LEASE, asked).await;
    if stopped == Stopped::Asked {
        Ok(())
    } else {
        Err(stopped.into())
    }
}

/// The secret of the daemon of `plot`, which is made if there is none.
async fn secret(plot: &OleaphPlot<Joined>) -> Result<Secret, NodeError> {
    let mut drawn = [0; 32];
    getrandom::fill(&mut drawn).map_err(std::io::Error::other)?;
    Ok(plot.secret(drawn).await?)
}

/// The other spaces whose apps the program of `resident` calls, as a client
/// at `endpoint` reaches them which signs as the daemon of `plot`.
///
/// # Errors
///
/// When there is no such space, or it is no BFT one, whose members check who
/// signed a call.
async fn abroad(
    resident: &Resident,
    endpoint: &Endpoint,
    plot: &OleaphPlot<Joined>,
) -> Result<BTreeMap<SpaceName, Abroad<Joined>>, NodeError> {
    let names: BTreeSet<&SpaceName> = resident.apps().filter_map(Callee::space).collect();
    let mut spaces = BTreeMap::new();
    if names.is_empty() {
        return Ok(spaces);
    }
    let key = secret(plot).await?.key();
    let signer = Signer::key(key.clone());
    let entry = resident.joining().entry();
    // Whoever controls those spaces lets it in by that.
    let said = format!("{} signs as {}\n", resident.daemon(), signer.sender());
    tokio::io::stderr().write_all(said.as_bytes()).await?;
    let client = Arc::new(entry.speaking_as(endpoint, signer).await?);
    for name in names {
        let space = resolve(&client, name).await?;
        if client.assurance(space) != Some(Assurance::Bft) {
            return Err(NodeError::Unguarded(name.clone()));
        }
        let (shards, runtime) = (Arc::clone(&client), Handle::current());
        let known = Abroad::new(shards, (space, name.as_str()), key.clone(), runtime);
        let _new = spaces.insert(name.clone(), known);
    }
    Ok(spaces)
}

/// `named` with the tokens in its file. Runners tell each other over `board`
/// what a service sends only once.
fn connected(named: &Named, board: impl Board + Send + 'static) -> std::io::Result<Platform> {
    Ok(match named {
        Named::Discord(bot) => discord(bot)?.into(),
        Named::Slack(app) => slack(app)?.into(),
        Named::Telegram(bot) => telegram(bot)?.into(),
        Named::Twitch(bot) => twitch(bot)?.with_board(board).into(),
    })
}

fn discord(named: &platform::Discord) -> std::io::Result<Discord> {
    let bot = Discord::new(std::fs::read_to_string(named.token())?.trim());
    Ok(match named.at() {
        Some((gateway, api)) => bot.at(gateway, api),
        None => bot,
    })
}

fn telegram(named: &platform::Telegram) -> std::io::Result<Telegram> {
    let bot = Telegram::new(std::fs::read_to_string(named.token())?.trim());
    Ok(match named.at() {
        Some(url) => bot.at(url),
        None => bot,
    })
}

fn twitch(named: &platform::Twitch) -> std::io::Result<Twitch> {
    let text = std::fs::read_to_string(named.credentials())?;
    let mut words = text.split_whitespace();
    let (Some(id), Some(secret), Some(token), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(std::io::Error::other(format!(
            "{} needs the app's id, its secret and a refresh token",
            named.credentials().display()
        )));
    };
    let bot = Twitch::new(TwitchCredentials::new(id, secret, token));
    Ok(match named.at() {
        Some(url) => bot.at(url),
        None => bot,
    })
}

fn slack(named: &platform::Slack) -> std::io::Result<Slack> {
    let text = std::fs::read_to_string(named.tokens())?;
    let mut tokens = text.split_whitespace();
    let (Some(app), Some(bot), None) = (tokens.next(), tokens.next(), tokens.next()) else {
        return Err(std::io::Error::other(format!(
            "{} needs two tokens, the app's and the bot's",
            named.tokens().display()
        )));
    };
    let app = Slack::new(app, bot);
    Ok(match named.at() {
        Some(url) => app.at(url),
        None => app,
    })
}
