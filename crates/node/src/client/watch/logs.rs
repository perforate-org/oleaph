//! Looks at what the calls of an app logged, or a space's database, on every node that may have run
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, SystemTime};

use futures_util::future::join_all;
use oleaph_client::{Client, Reach};
use oleaph_consensus::{NodeId, Peer};
use oleaph_join::resolve;
use oleaph_logs::{Moment, Place, Query};
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_shard::SpaceId;
use oleaph_storage::place_of;
use tokio::io::{AsyncWriteExt as _, stderr, stdout};

use super::asking::{Asking, Untold};
use super::question::{Inquiry, Of, Question};
use super::said::{Gathered, Seen};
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
    let nodes = client.keepers(space);
    if nodes.is_empty() {
        return Err(Unrecorded::Uncontrolled(name.clone()).into());
    }
    let of = Of::Named(name.clone(), looking.source().clone());
    let asking = Asking::new(quic.clone(), nodes);
    let lookout = Lookout::new(asking, (place(&client, space), of));
    let lookout = lookout.and_before(&quic, &client, (space, name)).await;
    let began = now();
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
    let asking = Asking::of(quic.clone(), client, space);
    let lookout = Lookout::new(asking, (place(client, space), of));
    let lookout = lookout.and_before(&quic, client, (space, &name)).await;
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
    let of = (whole(space), Of::Any(source));
    let lookout = Lookout::new(Asking::new(quic, nodes), of);
    let mut gathered = lookout.gather(wanted.query(now())).await;
    gathered.keep_last(wanted.most());
    gathered
}

/// Where the apps of `space` run, by the id `client` knows it by.
pub(super) fn place(client: &Client<impl Reach, Wall>, space: SpaceId) -> Place {
    client.home(space).map_or_else(
        || whole(space),
        |(shard, tenant)| place_of(shard.get(), &tenant.prefix()),
    )
}

/// Where the apps of `space` run, which has shards of its own.
fn whole(space: SpaceId) -> Place {
    Place::Space(space.get().into())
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
    asking: Asking,
    /// What each is asked, but for which calls.
    question: Question,
    /// The nodes of the shards that the space left lately, and what those are
    /// asked.
    before: Vec<(Asking, Question)>,
    /// Why it is not known where the space was before, if it is not.
    unknown: Option<String>,
}

impl Lookout {
    fn new(asking: Asking, (place, of): (Place, Of)) -> Self {
        Self {
            asking,
            question: Question::new(place, of, Query::last(0)),
            before: Vec::new(),
            unknown: None,
        }
    }

    /// The same, which also asks the nodes of the shards that `space`, as
    /// `client` knows the one `name`, left lately.
    async fn and_before(
        self,
        quic: &Quic,
        client: &Client<Quic, Wall>,
        (space, name): (SpaceId, &SpaceName),
    ) -> Self {
        let Some((_, tenant)) = client.home(space) else {
            return self;
        };
        let second = Duration::from_millis(now().millis()).as_secs();
        let left = match client.lodging().left(name, second).await {
            Ok(left) => left.into_iter(),
            Err(why) => {
                let unknown = format!("where {name} was before is not known: {why}");
                return Self {
                    unknown: Some(unknown),
                    ..self
                };
            }
        };
        let before = left.map(|(shard, nodes)| {
            let place = place_of(shard.get(), &tenant.prefix());
            (Asking::new(quic.clone(), nodes), self.question.at(place))
        });
        let before = before.collect();
        Self { before, ..self }
    }

    /// What all of the nodes tell of what `query` asks for.
    async fn gather(&self, query: Query) -> Gathered {
        let mut gathered = Gathered::default();
        gathered.lack(self.unknown.clone());
        let before = self.before.iter().map(async |(asking, question)| {
            let inquiry = Inquiry::Logs(question.asking(query.clone()));
            asking.ask(&inquiry).await
        });
        for (node, told) in join_all(before).await.into_iter().flatten() {
            // One that has no logs of the space knows nothing of it any more.
            if told != Err(Untold::Barred) {
                gathered.take(node, told);
            }
        }
        let inquiry = Inquiry::Logs(self.question.asking(query));
        for (node, told) in self.asking.ask(&inquiry).await {
            gathered.take(node, told);
        }
        gathered
    }
}
