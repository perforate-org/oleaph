//! A resident program as a group of processes, which Unix ends whole.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use lenticel_core::AmbiguousPolicy;
use lenticel_core::Board;
use lenticel_http::Destination;
use lenticel_runner::{
    Discord, Hooks, Platform, Program, Quiet, Slack, Stopped, Telegram, Twitch, TwitchCredentials,
    Worker, keep,
};
use oleaph_client::Shards as _;
use oleaph_join::resolve;
use oleaph_lenticel::{Fetcher, OleaphBoard, OleaphLease, OleaphMailbox, OleaphPlot, Secret};
use oleaph_meta::{Assurance, SpaceName};
use oleaph_passes::Password;
use tokio::runtime::Handle;
use tokio::signal::ctrl_c;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tracing_subscriber::filter::LevelFilter;

use crate::NodeError;
use crate::args::Resident;
use crate::args::platform::{self, Askers, Platform as Named, Work};
use crate::client::daemon::elsewhere::{Elsewhere, Joined};
use crate::client::look;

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
        .with_writer(io::stderr)
        .init();
    let joining = resident.joining();
    let hooks = Hooks::unpack(&joining.entry().dir().join("lenticel"))?;
    let (command, args) = resident.program();
    let mut program = args.iter().fold(Program::new(command), Program::arg);
    let redis = resident
        .redis()
        .map(|addr| io::Result::Ok((std::net::TcpListener::bind(addr)?, Password::random()?)))
        .transpose()?;
    if let Some((listener, password)) = &redis {
        // Its scripts run here, on what the open turn wrote.
        crate::speak_lua();
        // Others on the machine reach the address too.
        let (password, at) = (password.text().unwrap_or_default(), listener.local_addr()?);
        program = program.env("REDIS_URL", format!("redis://:{password}@{at}"));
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
    let sender = oleaph_http::Sender::new(crate::chores::outcall::PATIENCE)?;
    let mut plot = OleaphPlot::new(Arc::clone(&shards), space, name, runtime)
        .claimed_with(&lease)
        .sending(Arc::new(oleaph_http::Outside::new(sender)));
    if let Some((listener, password)) = redis {
        plot = plot.with_redis(listener, &password);
    }
    let others = Elsewhere::of(resident);
    let elsewhere = if others.is_empty() {
        None
    } else {
        let key = secret(&plot).await?.key();
        Some(Elsewhere::reach(resident, others, (&endpoint, key)).await?)
    };
    let program = program.hooked(&hooks)?;
    let worker = match resident.work() {
        Work::Events(platform) => Worker::new(program, connected(platform, board)?),
        Work::Both(platform, _) => Worker::new(program, connected(platform, board)?).with_jobs(),
        Work::Requests(_) => Worker::new(program, Quiet::new(secret(&plot).await?.as_str())),
    }
    // Discord knows a second message by its nonce, and its other
    // requests change nothing the second time. Slack and Telegram
    // post a message twice, which is better than a program that no longer
    // answers.
    .on_ambiguity(AmbiguousPolicy::RetrySend);
    let reached = |other: &SpaceName| {
        let missing = || oleaph_join::Error::NoSpace(other.clone());
        elsewhere.as_ref().ok_or_else(missing)
    };
    let worker = resident.apps().try_fold(worker, |worker, callee| {
        let app = callee.app().clone();
        let called = match callee.space() {
            Some(other) => plot.app_abroad(&reached(other)?.called(other)?, app),
            None => plot.app(app),
        };
        let called = Destination::here(Arc::new(called));
        Ok::<_, NodeError>(worker.with_service(&callee.host(), called))
    })?;
    // They end with this.
    let mut fetching = JoinSet::new();
    for other in resident
        .work()
        .askers()
        .into_iter()
        .flat_map(Askers::others)
    {
        let asking = reached(other)?.asking(other, name)?;
        let mailbox = OleaphMailbox::new(Arc::clone(&shards), space, name);
        let fetcher = Fetcher::new(mailbox, other.as_str(), asking);
        let _task = fetching.spawn(fetcher.run(plot.running()));
    }
    if let Some(elsewhere) = elsewhere {
        let there = Arc::clone(elsewhere.client());
        let _task = fetching.spawn(async move { look(&there, |_| {}).await });
    }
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
    getrandom::fill(&mut drawn).map_err(io::Error::other)?;
    Ok(plot.secret(drawn).await?)
}

/// `named` with the tokens in its file. Runners tell each other over `board`
/// what a service sends only once.
fn connected(named: &Named, board: impl Board + Send + 'static) -> io::Result<Platform> {
    Ok(match named {
        Named::Discord(bot) => discord(bot)?.into(),
        Named::Slack(app) => slack(app)?.into(),
        Named::Telegram(bot) => telegram(bot)?.into(),
        Named::Twitch(bot) => twitch(bot)?.with_board(board).into(),
    })
}

fn discord(named: &platform::Discord) -> io::Result<Discord> {
    let bot = Discord::new(std::fs::read_to_string(named.token())?.trim());
    Ok(match named.at() {
        Some((gateway, api)) => bot.at(gateway, api),
        None => bot,
    })
}

fn telegram(named: &platform::Telegram) -> io::Result<Telegram> {
    let bot = Telegram::new(std::fs::read_to_string(named.token())?.trim());
    Ok(match named.at() {
        Some(url) => bot.at(url),
        None => bot,
    })
}

fn twitch(named: &platform::Twitch) -> io::Result<Twitch> {
    let text = std::fs::read_to_string(named.credentials())?;
    let mut words = text.split_whitespace();
    let (Some(id), Some(secret), Some(token), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(io::Error::other(format!(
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

fn slack(named: &platform::Slack) -> io::Result<Slack> {
    let text = std::fs::read_to_string(named.tokens())?;
    let mut tokens = text.split_whitespace();
    let (Some(app), Some(bot), None) = (tokens.next(), tokens.next(), tokens.next()) else {
        return Err(io::Error::other(format!(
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
