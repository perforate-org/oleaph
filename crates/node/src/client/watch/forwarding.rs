//! Sends what a space logs on to elsewhere, where it is kept longer or looked
//! at together with other logs.
//!
//! It is a client that does so, not the nodes: whoever looks after the space
//! runs it, and nobody else needs to know what opens the places. What it sent
//! is kept in files of its own. It takes note of how far it is only once
//! something is at its place, so that a call may be there twice, with the same
//! number, but is not left out unless a node has forgotten it by then.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_client::Client;
use oleaph_join::resolve;
use oleaph_logs::Place;
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_otlp::Call;
use oleaph_shard::SpaceId;
use oleaph_wal::disk;
use tokio::io::{AsyncWriteExt as _, stderr};
use tokio::time::Instant;

use self::following::{Following, Shelf, keep};
use self::sending::{Batch, Trouble};
use super::asking::{Silence, Untold};
use super::logs::now;
use super::question::{Inquiry, News, Tailing};
use super::whereabouts::Whereabouts;
use crate::NodeError;
use crate::args::keeping::forwarding::{Destination, Forwarding, Lasting, Outlet};
use crate::args::looking::Source;
use crate::chores::install::Unrecorded;
use crate::client::keeping::off;

mod following;
mod sending;

/// How often what is new is asked for.
const EVERY: Duration = Duration::from_secs(5);

/// How many bytes of calls are sent without waiting for more.
const MUCH: u64 = 4 << 20;

/// How long it waits before it tries again, at first and at most.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// Sends logs on as `forwarding` tells: once, and says how many calls went
/// where, or until the process ends.
///
/// # Errors
///
/// When the places cannot be told, it cannot join the cluster, this client
/// does not control the space, or, told to send once, not all was sent.
pub async fn forward(forwarding: &Forwarding) -> Result<String, NodeError> {
    let destinations = forwarding.destinations().open()?;
    let (entry, name) = (forwarding.joining().entry(), forwarding.joining().space());
    let (endpoint, client) = entry.join().await?;
    let space = resolve(&client, name).await?;
    let from = Cluster {
        quic: entry.introduced(&endpoint)?,
        client,
        space: (space, name.clone()),
        sources: forwarding.sources().clone(),
    };
    let dir = entry.dir().join("forwarded").join(name.as_str());
    disk::create_dir_all(&dir)?;
    let forwarders = destinations.into_iter().map(|to| {
        let forwarder = Forwarder::open(to, name, &dir)?;
        Ok(forwarder.run(&from, forwarding.lasting()))
    });
    let forwarders = forwarders.collect::<io::Result<Vec<_>>>()?;
    let ended = join_all(forwarders).await;
    let ended = ended.into_iter().collect::<Result<Vec<_>, _>>()?;
    let lines: Vec<String> = ended.iter().map(ToString::to_string).collect();
    let shown = lines.join("\n");
    if ended.iter().all(Ended::is_whole) {
        Ok(shown)
    } else {
        Err(NodeError::Unforwarded(shown))
    }
}

/// Where the logs come from.
struct Cluster {
    quic: Quic,
    client: Client<Quic, Wall>,
    space: (SpaceId, SpaceName),
    sources: BTreeSet<Source>,
}

impl Cluster {
    /// Where the space logs, and did lately.
    async fn whereabouts(&self) -> Whereabouts {
        // Nodes come and go. Those it knows are asked if none tells it more.
        let _learned = self.client.learn().await;
        let (space, name) = &self.space;
        Whereabouts::find(&self.quic, &self.client, (*space, name), now()).await
    }

    /// What each node of `whereabouts` logged after what `following` has.
    async fn news(&self, whereabouts: &Whereabouts, following: &Following) -> Vec<(Shelf, Told)> {
        let inquiry = |node, place: &Place| {
            let positions = following.positions(&(node, place.clone()));
            let of = (place.clone(), Some(self.space.1.clone()));
            Inquiry::Tail(Tailing::new(of, self.sources.clone(), positions))
        };
        whereabouts.ask(inquiry).await
    }
}

/// Where it is not known yet that there is nothing more.
fn unread(told: &[(Shelf, Told)]) -> BTreeSet<&Place> {
    let more = told
        .iter()
        .filter(|(_, told)| !told.as_ref().is_ok_and(Vec::is_empty));
    more.map(|((_, place), _)| place).collect()
}

/// What a node told.
type Told = Result<News, Untold>;

/// How it went to send what there was.
#[derive(Debug, PartialEq, Eq)]
struct Ended {
    to: String,
    sent: usize,
    /// What is not there, and why.
    missing: Vec<String>,
}

impl Ended {
    const fn is_whole(&self) -> bool {
        self.missing.is_empty()
    }
}

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: sent {} calls", self.to, self.sent)?;
        let mut missing = self.missing.iter();
        missing.try_for_each(|line| write!(f, "\n{}: {line}", self.to))
    }
}

/// Whether the nodes had something new.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// They may have more.
    Some,
    /// That was all.
    None,
}

impl Read {
    /// How long to wait before they are asked again.
    const fn pause(self) -> Duration {
        match self {
            Self::Some => Duration::ZERO,
            Self::None => EVERY,
        }
    }
}

/// What sends logs on to one place.
struct Forwarder {
    to: Destination,
    space: String,
    following: Following,
    /// Where it asks for more, once it knows.
    whereabouts: Option<Whereabouts>,
    /// Where it keeps how far it is.
    kept: (PathBuf, PathBuf),
    /// What was read, but not sent.
    waiting: Vec<Call>,
    /// When the first of that was read, or of what only moves on where it is.
    since: Option<Instant>,
    /// What it said last is amiss with the nodes.
    amiss: BTreeSet<String>,
}

impl Forwarder {
    /// One that goes on sending the logs of `space` to `to` from where a file
    /// in `dir` says.
    fn open(to: Destination, space: &SpaceName, dir: &Path) -> io::Result<Self> {
        let path = dir.join(to.name().as_str());
        Ok(Self {
            following: Following::from(space.to_string(), &path)?,
            to,
            whereabouts: None,
            space: space.to_string(),
            kept: (dir.to_owned(), path),
            waiting: Vec::new(),
            since: None,
            amiss: BTreeSet::new(),
        })
    }

    /// Sends what `from` has for as long as `lasting` says.
    async fn run(self, from: &Cluster, lasting: Lasting) -> Result<Ended, NodeError> {
        match lasting {
            Lasting::Once => self.send_all(from).await,
            Lasting::On => self.send_on(from).await,
        }
    }

    /// Sends what there is, and says how that went.
    async fn send_all(mut self, from: &Cluster) -> Result<Ended, NodeError> {
        let mut ended = Ended {
            to: self.to.name().to_string(),
            sent: 0,
            missing: Vec::new(),
        };
        loop {
            match self.read(from).await? {
                Read::None => break,
                Read::Some => match self.send().await {
                    Ok(sent) => ended.sent = ended.sent.saturating_add(sent),
                    Err(trouble) => {
                        ended.missing.push(trouble.why);
                        break;
                    }
                },
            }
        }
        ended.missing.extend(self.amiss);
        Ok(ended)
    }

    /// Sends what there is and what comes, for good.
    async fn send_on(mut self, from: &Cluster) -> Result<Ended, NodeError> {
        let mut read = self.read(from).await?;
        loop {
            if self.is_due(Instant::now()) {
                self.send_at_last().await;
            }
            tokio::time::sleep(read.pause()).await;
            read = self.read_on(from).await;
        }
    }

    /// Asks the nodes for what is new, unless this client is told that it does
    /// not control the space: it did, and may again.
    async fn read_on(&mut self, from: &Cluster) -> Read {
        match self.read(from).await {
            Ok(read) => read,
            Err(barred) => {
                self.complain(&barred.to_string()).await;
                Read::None
            }
        }
    }

    /// Asks the nodes for what is new.
    async fn read(&mut self, from: &Cluster) -> Result<Read, NodeError> {
        let known = self.whereabouts.take();
        let known = known.and_then(|known| known.lasting(Instant::now()));
        let mut whereabouts = match known {
            Some(known) => known,
            None => from.whereabouts().await,
        };
        let told = from.news(&whereabouts, &self.following).await;
        // What a space left has nothing more once it was read: it is asked
        // again when the space is looked for again, for calls that ran on.
        whereabouts.only(&unread(&told));
        let unknown = whereabouts.unknown().map(str::to_owned);
        self.whereabouts = Some(whereabouts);
        let (read, amiss) = self.hear(told, unknown).ok_or_else(|| {
            let (_, name) = &from.space;
            Unrecorded::Uncontrolled(name.clone())
        })?;
        for line in amiss {
            self.complain(&line).await;
        }
        Ok(read)
    }

    /// Takes in what each node told, `all` of it, and says what is amiss that
    /// was not before. If each says that this client does not control the
    /// space, there is nothing. What is `unknown` is amiss too.
    fn hear(
        &mut self,
        all: Vec<(Shelf, Told)>,
        unknown: Option<String>,
    ) -> Option<(Read, Vec<String>)> {
        let (mut silence, mut news) = (Silence::default(), Vec::new());
        for (there, told) in all {
            match told {
                Ok(told) => news.push((there, told)),
                Err(untold) => silence.add(there.0, untold),
            }
        }
        if news.is_empty() && silence.is_barred() {
            return None;
        }
        let amiss: BTreeSet<String> = silence.lines().chain(unknown).collect();
        let mut lines: Vec<String> = amiss.difference(&self.amiss).cloned().collect();
        self.amiss = amiss;
        news.retain(|(_, told)| !told.is_empty());
        if news.is_empty() {
            return Some((Read::None, lines));
        }
        let _since = self.since.get_or_insert_with(Instant::now);
        for (there, told) in news {
            let new = self.following.take(&there, told);
            self.waiting.extend(new.calls);
            if new.lost > 0 {
                let node = there.0;
                lines.push(format!("{node} kept no logs of {} calls", new.lost));
            }
        }
        Some((Read::Some, lines))
    }

    /// Whether what it read is to be sent `now`: a collector takes it as it
    /// comes, and a file is to have some of it.
    fn is_due(&self, now: Instant) -> bool {
        let period = match self.to.outlet() {
            Outlet::Files(files) if !self.waiting.is_empty() => files.period(),
            Outlet::Files(_) | Outlet::Collector(_) => Duration::ZERO,
        };
        let much = self.waiting.iter().map(Call::size).sum::<u64>() >= MUCH;
        self.since
            .is_some_and(|since| much || now.saturating_duration_since(since) >= period)
    }

    /// Sends what it read, and tells how many calls that was. If something is
    /// left it waits on.
    async fn send(&mut self) -> Result<usize, Trouble> {
        let mut batch = Batch::new(std::mem::take(&mut self.waiting));
        let sent = batch.send(self.to.outlet(), &self.space).await;
        let done = batch.done();
        self.waiting = batch.into_left();
        for refused in sent? {
            self.complain(&refused).await;
        }
        let (written, (dir, path)) = (self.following.written()?, self.kept.clone());
        off(move || keep(&written, &dir, &path)).await??;
        self.since = None;
        Ok(done)
    }

    /// Sends what it read, however often it has to try.
    async fn send_at_last(&mut self) {
        let mut pause = FIRST_PAUSE;
        while let Err(trouble) = self.send().await {
            self.complain(&trouble.why).await;
            tokio::time::sleep(trouble.after.unwrap_or(pause).min(LONGEST_PAUSE)).await;
            pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
        }
    }

    /// Tells whoever runs it what is amiss.
    async fn complain(&self, what: &str) {
        let told = format!("oleaph: {}: {what}\n", self.to.name());
        // There is nobody else to tell.
        let _told = stderr().write_all(told.as_bytes()).await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use oleaph_consensus::NodeId;
    use oleaph_logs::Place;
    use tokio::time::Instant;

    use super::following::tests::{news, shelf};
    use super::{Ended, Forwarder, MUCH, Read, Untold, unread};
    use crate::args::keeping::forwarding::tests::opened;

    /// What sends logs to `address`, and keeps what it knows in `dir`.
    fn forwarder(dir: &Path, address: &str) -> Forwarder {
        let mut places = opened(dir.join("places"), &format!("there {address}\n")).unwrap();
        let space = "games".parse().unwrap();
        Forwarder::open(places.pop().unwrap(), &space, dir).unwrap()
    }

    #[test]
    fn it_says_how_many_calls_went_where_and_what_is_missing() {
        let mut ended = Ended {
            to: "there".to_owned(),
            sent: 2,
            missing: Vec::new(),
        };
        assert!(ended.is_whole());
        assert_eq!(ended.to_string(), "there: sent 2 calls");
        ended.missing.push("no disk".to_owned());
        assert!(!ended.is_whole());
        assert_eq!(ended.to_string(), "there: sent 2 calls\nthere: no disk");
    }

    #[test]
    fn it_waits_only_once_it_read_all() {
        assert_eq!(Read::Some.pause(), Duration::ZERO);
        assert_eq!(Read::None.pause(), Duration::from_secs(5));
    }

    #[tokio::test]
    async fn what_is_amiss_is_told_of_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut forwarder = forwarder(dir.path(), "otlp+http://host/v1/logs");
        let two = || shelf(2);
        let one = || shelf(1);
        let silent = || Err(Untold::Silent("timed out".to_owned()));
        let barred = || Err(Untold::Barred);
        let said = || vec!["n1 did not answer: timed out".to_owned()];
        let none = Some((Read::None, Vec::new()));
        assert_eq!(
            forwarder.hear(vec![(one(), barred()), (two(), barred())], None),
            None
        );
        assert_eq!(
            forwarder.hear(vec![(one(), silent())], None),
            Some((Read::None, said()))
        );
        assert_eq!(forwarder.hear(vec![(one(), silent())], None), none);
        assert_eq!(forwarder.hear(vec![(one(), Ok(Vec::new()))], None), none);
        assert!(forwarder.since.is_none(), "there was nothing");
        // One that knows better is enough.
        let new = Ok(news("shop", &[1, 2], (1, 0)));
        let some = |line: &str| Some((Read::Some, vec![line.to_owned()]));
        assert_eq!(
            forwarder.hear(vec![(one(), barred()), (two(), new)], None),
            some("n1 tells this client nothing of the space")
        );
        assert_eq!(forwarder.waiting.len(), 2);
        assert!(forwarder.since.is_some());
        let lost = Ok(news("shop", &[], (2, 3)));
        assert_eq!(
            forwarder.hear(vec![(one(), lost)], None),
            some("n1 kept no logs of 3 calls")
        );
        let gone = || Some("where games was is not known".to_owned());
        assert_eq!(
            forwarder.hear(Vec::new(), gone()),
            Some((Read::None, gone().into_iter().collect()))
        );
        assert_eq!(forwarder.hear(Vec::new(), gone()), none);
    }

    #[test]
    fn a_place_is_read_once_each_node_there_tells_nothing_new() {
        let there = |space| Place::Space(space);
        let at = |space, node| (NodeId::new(node), there(space));
        let new = Ok(news("shop", &[1], (1, 0)));
        let silent = Err(Untold::Silent("timed out".to_owned()));
        let told = [
            (at(1, 1), Ok(Vec::new())),
            (at(2, 1), Ok(Vec::new())),
            (at(2, 2), new),
            (at(3, 1), silent),
        ];
        assert_eq!(unread(&told), [&there(2), &there(3)].into());
    }

    //= docs/apps.md#send-the-logs-elsewhere
    //# A service is sent what is new at once.
    #[tokio::test(start_paused = true)]
    async fn a_file_is_to_have_some_of_it_and_a_service_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let began = Instant::now();
        let later = |seconds| began + Duration::from_secs(seconds);
        let hears = |forwarder: &mut Forwarder, millis: &[u64]| {
            let new = Ok(news("shop", millis, (1, 0)));
            assert!(forwarder.hear(vec![(shelf(1), new)], None).is_some());
        };
        let mut service = forwarder(dir.path(), "otlp+http://host/v1/logs");
        assert!(!service.is_due(later(999)), "there is nothing");
        hears(&mut service, &[1]);
        assert!(service.is_due(began));

        let there = dir.path().join("logs");
        let mut files = forwarder(dir.path(), there.to_str().unwrap());
        hears(&mut files, &[]);
        assert!(files.is_due(began), "only how far it is moves on");
        hears(&mut files, &[1]);
        assert!(!files.is_due(later(299)));
        assert!(files.is_due(later(300)));
        let count = MUCH.div_ceil(files.waiting[0].size());
        let call = files.waiting[0].clone();
        files.waiting = vec![call; usize::try_from(count).unwrap()];
        assert!(files.is_due(began));
        let _one = files.waiting.pop();
        assert!(!files.is_due(began));
    }
}
