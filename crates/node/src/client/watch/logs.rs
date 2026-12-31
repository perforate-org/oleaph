//! Looks at what the calls of an app logged, or a space's database, on every node that may have run
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, SystemTime};

use oleaph_client::Client;
use oleaph_consensus::{NodeId, Peer};
use oleaph_join::resolve;
use oleaph_logs::{Moment, Place, Query};
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_shard::SpaceId;
use tokio::io::{AsyncWriteExt as _, stderr, stdout};
use tokio::time::Instant;

use super::question::{Inquiry, Of, Question};
use super::said::{Gathered, Seen};
use super::whereabouts::Whereabouts;
use crate::NodeError;
use crate::args::looking::{Going, Looking, Source, Wanted};
use crate::chores::install::Unrecorded;

/// How often what is new is asked for.
const EVERY: Duration = Duration::from_secs(1);

/// How far back what is new is looked for, in milliseconds: a call shows on a
/// node some time after its moment, and the clocks of nodes differ.
const BACK: u64 = 30_000;

/// The most calls of a node that are new at once.
const MOST_NEW: usize = 10_000;

/// Shows what `looking` asks for on stdout, and what is missing from it on
/// stderr, until there is no more to come.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such space, or
/// this client controls it on none of its nodes.
pub async fn show(looking: &Looking) -> Result<(), NodeError> {
    let (entry, name) = (looking.joining().entry(), looking.joining().space());
    let (endpoint, client) = entry.join().await?;
    let space = resolve(&client, name).await?;
    let quic = entry.introduced(&endpoint)?;
    if client.keepers(space).is_empty() {
        return Err(Unrecorded::Uncontrolled(name.clone()).into());
    }
    let of = Of::Named(name.clone(), looking.source().clone());
    let began = now();
    let found = Whereabouts::find(&quic, &client, (space, name), began).await;
    let mut lookout = Lookout::new(found, of);
    let mut gathered = lookout.gather(looking.wanted().query(began)).await;
    if gathered.is_barred() {
        return Err(Unrecorded::Uncontrolled(name.clone()).into());
    }
    let most = looking.wanted().most();
    gathered.keep_last(most);
    let mut told = BTreeSet::new();
    tell(&gathered, &mut told).await?;
    match looking.going() {
        Going::Once => return Ok(()),
        Going::On => {}
    }
    let mut seen = Seen::from(gathered.new_from(most, began), gathered);
    loop {
        tokio::time::sleep(EVERY).await;
        lookout = lookout.kept_up(&quic, &client, (space, name)).await;
        let since = now().before(BACK);
        let query = looking.wanted().query(began).up_to(MOST_NEW);
        let query = query.between(since, Moment::from_millis(u64::MAX));
        let new = seen.new_of(lookout.gather(query).await, since);
        tell(&new, &mut told).await?;
    }
}

/// The calls of `source` in the space `named` by its id and name that `wanted`
/// asks for, as every node that `client` knows of tells of them through
/// `quic`, a node's own.
pub(crate) async fn look(
    quic: Quic,
    client: &Client<Quic, Wall>,
    (named, source): ((SpaceId, SpaceName), &Source),
    wanted: &Wanted,
) -> String {
    let (space, name) = named;
    let of = Of::Named(name.clone(), source.clone());
    let found = Whereabouts::find(&quic, client, (space, &name), now()).await;
    let lookout = Lookout::new(found, of);
    let mut gathered = lookout.gather(wanted.query(now())).await;
    gathered.keep_last(wanted.most());
    written(&gathered, source)
}

/// What was `gathered` of `source`, for whoever asked at a node's console.
fn written(gathered: &Gathered, source: &Source) -> String {
    let mut lines = gathered.missing();
    lines.insert(0, gathered.calls().trim_end().to_owned());
    lines.retain(|line| !line.is_empty());
    if lines.is_empty() {
        return format!("ok: {source} logged nothing like that");
    }
    lines.join("\n")
}

/// What happened to the nodes that `client` knows of, a node's own, as `wanted`
/// asks for it and each of them tells through `quic`.
pub(crate) async fn look_at_nodes(
    quic: Quic,
    client: &Client<Quic, Wall>,
    wanted: &Wanted,
) -> String {
    // They are of no space, and so it matters not which is named.
    let of = (SpaceId::new(0), Some(Source::Node));
    let gathered = gathered(quic, client.peers(), of, wanted).await;
    written(&gathered, &Source::Node)
}

/// What each of `nodes`, asked through `quic`, tells of the last calls that
/// `wanted` asks for of `source` in `space`, or of all there.
pub(crate) async fn gathered(
    quic: Quic,
    nodes: BTreeMap<NodeId, Peer>,
    (space, source): (SpaceId, Option<Source>),
    wanted: &Wanted,
) -> Gathered {
    let found = Whereabouts::whole(quic, nodes, space);
    let lookout = Lookout::new(found, Of::Any(source));
    let mut gathered = lookout.gather(wanted.query(now())).await;
    gathered.keep_last(wanted.most());
    gathered
}

/// Shows what was `gathered`, and what is missing from it that was not `told`
/// before.
async fn tell(gathered: &Gathered, told: &mut BTreeSet<String>) -> io::Result<()> {
    let mut out = stdout();
    out.write_all(gathered.calls().as_bytes()).await?;
    out.flush().await?;
    let missing: BTreeSet<String> = gathered.missing().into_iter().collect();
    for line in missing.difference(told) {
        stderr()
            .write_all(format!("oleaph: {line}\n").as_bytes())
            .await?;
    }
    *told = missing;
    Ok(())
}

/// The moment it is.
pub(super) fn now() -> Moment {
    let now = oleaph_storage::Deadline::of(SystemTime::now());
    Moment::from_millis(now.millis())
}

/// What asks nodes for the logs of apps.
struct Lookout {
    whereabouts: Whereabouts,
    of: Of,
}

impl Lookout {
    const fn new(whereabouts: Whereabouts, of: Of) -> Self {
        Self { whereabouts, of }
    }

    /// Itself, or once a while passed one that looked again for `space`,
    /// which `client` knows by this id and `name`.
    async fn kept_up(
        self,
        quic: &Quic,
        client: &Client<Quic, Wall>,
        named: (SpaceId, &SpaceName),
    ) -> Self {
        let whereabouts = if let Some(lasting) = self.whereabouts.lasting(Instant::now()) {
            lasting
        } else {
            let _learned = client.learn().await;
            Whereabouts::find(quic, client, named, now()).await
        };
        Self::new(whereabouts, self.of)
    }

    /// What all of the nodes tell of what `query` asks for.
    async fn gather(&self, query: Query) -> Gathered {
        let mut gathered = Gathered::default();
        gathered.lack(self.whereabouts.unknown().map(str::to_owned));
        let inquiry = |_, place: &Place| {
            Inquiry::Logs(Question::new(place.clone(), self.of.clone(), query.clone()))
        };
        for ((node, _), told) in self.whereabouts.ask(inquiry).await {
            gathered.take(node, told);
        }
        gathered
    }
}
