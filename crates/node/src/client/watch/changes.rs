//! Tells whoever keeps a copy of a space elsewhere what it holds, and what
//! changes in it.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Shards;
use oleaph_join::resolve;
use oleaph_meta::SpaceName;
use oleaph_raft::Deadline;
use oleaph_trail::{Error, Follower, Known, Shown, Trail};
use serde_json::Value as Json;
use tokio::io::{AsyncWriteExt as _, stderr, stdout};
use tokio::time::{Instant, sleep};

use crate::NodeError;
use crate::args::archival::moment::Moment;
use crate::args::looking::{Beginning, Tracing};

/// How soon what changes is asked for again.
const EVERY: Duration = Duration::from_millis(100);

/// How soon a shard that did not answer is asked again.
const PATIENCE: Duration = Duration::from_secs(1);

/// How long a space that is to keep what it changes may take to begin with it:
/// its shards hear of it within some seconds.
const SETTLING: Duration = Duration::from_secs(10);

/// How often a line tells of nothing while nothing changes: whoever goes on from
/// its moment later does not ask for what no shard keeps any more.
const STILL: Duration = Duration::from_secs(10);

/// Tells what the space of `tracing` holds and changes, a line of JSON on stdout
/// for each moment.
///
/// It goes on until it is stopped.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such space, or that keeps
/// not what it changes, or not any more, and when nobody reads the lines.
pub async fn tell(tracing: &Tracing) -> Result<(), NodeError> {
    let joining = tracing.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let space = resolve(&client, joining.space()).await?;
    let client = Arc::new(client);
    let start = async || {
        let from = |after| Follower::new(Arc::clone(&client), space, after);
        Ok::<_, NodeError>(match tracing.beginning() {
            // What the copy begins with names all.
            Beginning::All => (Trail::of_all(from(client.now())), Shown::new(written)),
            Beginning::Now => after(from(client.now())).await?,
            Beginning::After(moment) => after(from(moment.deadline())).await?,
        })
    };
    let (mut trail, mut shown) = start().await?;
    let began = Instant::now();
    let mut last = None;
    loop {
        let known = trail.known();
        let moments = match trail.next(client.now()).await {
            Ok(moments) => moments,
            Err(error) => {
                let settles = last.is_none()
                    && began.elapsed() < SETTLING
                    && may_settle(&error, tracing.beginning());
                if !settles && !error.is_passing() {
                    return Err(unfollowed(error, joining.space()));
                }
                let line = format!("oleaph: {error}; asking again\n");
                stderr().write_all(line.as_bytes()).await?;
                sleep(PATIENCE).await;
                if settles {
                    (trail, shown) = start().await?;
                }
                continue;
            }
        };
        let lines = moments.iter();
        let lines = lines.filter_map(|moment| shown.line(moment, known));
        let mut lines: Vec<_> = lines.collect();
        let is_whole = known != trail.known();
        let is_still = || known == Known::All && last.unwrap_or(began).elapsed() >= STILL;
        if is_whole || (lines.is_empty() && is_still()) {
            lines.push(shown.still(trail.told()));
        }
        if !lines.is_empty() {
            put(&lines).await?;
            last = Some(Instant::now());
        }
        if known == Known::All {
            sleep(EVERY).await;
        }
    }
}

/// Whether what failed with `error` as it was to start from `beginning` may go
/// well from the next moment on, as the space has only just been told to keep
/// what it changes.
const fn may_settle(error: &Error, beginning: Beginning) -> bool {
    match error {
        Error::Unkept(_) => true,
        // Some shard began after the moment to start from.
        Error::Forgotten(_) => matches!(beginning, Beginning::All | Beginning::Now),
        Error::Unmapped(_) | Error::Unanswered(_) | Error::Unread(_) | Error::Failed(..) | _ => {
            false
        }
    }
}

/// Why the space called `name` can be followed no further.
fn unfollowed(error: Error, name: &SpaceName) -> NodeError {
    match error {
        Error::Unkept(_) => NodeError::Unfollowable(name.clone()),
        Error::Forgotten(moment) => NodeError::Forgotten(Moment::at(moment)),
        Error::Unmapped(_) | Error::Unanswered(_) | Error::Unread(_) | Error::Failed(..) | _ => {
            error.into()
        }
    }
}

/// What `follower` tells, by the names that its space has.
async fn after<S: Shards>(follower: Follower<S>) -> Result<(Trail<S>, Shown), NodeError> {
    let names = follower.names().await?;
    Ok((Trail::on(follower), Shown::by(names, written)))
}

/// Writes each of `lines` on stdout.
async fn put(lines: &[Json]) -> io::Result<()> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&line.to_string());
        text.push('\n');
    }
    let mut out = stdout();
    out.write_all(text.as_bytes()).await?;
    out.flush().await
}

/// `at`, as `--from` reads it.
fn written(at: Deadline) -> String {
    Moment::at(at).to_string()
}
