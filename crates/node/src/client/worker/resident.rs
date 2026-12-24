//! A resident program as a group of processes, which Unix ends whole.

use std::sync::Arc;
use std::time::Duration;

use lenticel_core::AmbiguousPolicy;
use lenticel_runner::{DiscordWorker, Hooks, Program, Stopped, keep};
use oleaph_client::Shards as _;
use oleaph_join::resolve;
use oleaph_lenticel::{OleaphLease, OleaphPlot};
use oleaph_meta::Assurance;
use tokio::runtime::Handle;
use tokio::signal::ctrl_c;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::filter::LevelFilter;

use crate::NodeError;
use crate::args::Working;

/// How long after a worker's last sign of life another may take its place.
const LEASE: Duration = Duration::from_secs(6);

/// Runs a resident program whenever no other process runs it, until a
/// signal asks this one to end.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such CFT
/// namespace, the token cannot be read, or the program cannot go on
/// without its operator.
pub async fn run(working: &Working) -> Result<(), NodeError> {
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .with_writer(std::io::stderr)
        .init();
    let joining = working.joining();
    let hooks = Hooks::unpack(&joining.entry().dir().join("lenticel"))?;
    let (command, args) = working.program();
    let mut program = args.iter().fold(Program::new(command), Program::arg);
    let redis = working
        .redis()
        .map(std::net::TcpListener::bind)
        .transpose()?;
    if let Some(listener) = &redis {
        // Its scripts run here, on what the open turn wrote.
        crate::speak_lua();
        program = program.env("REDIS_URL", format!("redis://{}", listener.local_addr()?));
    }
    let token = std::fs::read_to_string(working.token())?;
    let mut bot = DiscordWorker::new(program.hooked(&hooks)?, token.trim())
        // Discord knows a second message by its nonce, and its other
        // requests change nothing the second time.
        .on_ambiguity(AmbiguousPolicy::RetrySend);
    if let Some(discord) = working.discord() {
        bot = bot.at(discord.gateway(), discord.api());
    }

    let (_endpoint, client) = joining.entry().join().await?;
    let namespace = resolve(&client, joining.namespace()).await?;
    if client.assurance(namespace) != Some(Assurance::Cft) {
        return Err(NodeError::Untrusting(joining.namespace().clone()));
    }
    let (shards, runtime) = (Arc::new(client), Handle::current());
    let name = working.worker();
    let lease = OleaphLease::new(Arc::clone(&shards), namespace, name, runtime.clone());
    let mut plot = OleaphPlot::new(shards, namespace, name, runtime).claimed_with(&lease);
    if let Some(listener) = redis {
        plot = plot.with_redis(listener);
    }
    let mut ended = signal(SignalKind::terminate())?;
    let asked = async {
        tokio::select! {
            _ = ended.recv() => {}
            _ = ctrl_c() => {}
        }
    };
    let stopped = keep(&mut plot, &bot, lease, LEASE, asked).await;
    if stopped == Stopped::Asked {
        Ok(())
    } else {
        Err(stopped.into())
    }
}
