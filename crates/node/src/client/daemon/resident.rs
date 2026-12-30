//! A resident program as a group of processes, which Unix ends whole.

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
use oleaph_lenticel::{OleaphBoard, OleaphLease, OleaphPlot};
use oleaph_meta::Assurance;
use oleaph_storage::AppName;
use tokio::runtime::Handle;
use tokio::signal::ctrl_c;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::filter::LevelFilter;

use crate::NodeError;
use crate::args::Resident;
use crate::args::platform::{self, Platform as Named, Work};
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
    let (_endpoint, client) = joining.entry().join().await?;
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
    let program = program.hooked(&hooks)?;
    let worker = match resident.work() {
        Work::Events(platform) => Worker::new(program, connected(platform, board)?),
        Work::Both(platform) => Worker::new(program, connected(platform, board)?).with_jobs(),
        Work::Requests => {
            let mut drawn = [0; 32];
            getrandom::fill(&mut drawn).map_err(std::io::Error::other)?;
            Worker::new(program, Quiet::new(plot.secret(drawn).await?.as_str()))
        }
    }
    // Discord knows a second message by its nonce, and its other
    // requests change nothing the second time. Slack and Telegram
    // post a message twice, which is better than a program that no longer
    // answers.
    .on_ambiguity(AmbiguousPolicy::RetrySend);
    let worker = resident.apps().fold(worker, |worker, app| {
        let called = Destination::here(Arc::new(plot.app(app.clone())));
        worker.with_service(&host(app), called)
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

/// The host at which the program finds `app`. No name server knows one that
/// ends so: the program's requests to it never leave the runner.
fn host(app: &AppName) -> String {
    format!("{app}.oleaph.internal")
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

#[cfg(test)]
mod tests {
    use super::host;

    //= docs/daemons.md#calling-an-app
    //# The address is `http://`, the app's name, then `.oleaph.internal`.
    #[test]
    fn an_app_is_at_a_host_of_its_own() {
        assert_eq!(host(&"shop".parse().unwrap()), "shop.oleaph.internal");
    }
}
