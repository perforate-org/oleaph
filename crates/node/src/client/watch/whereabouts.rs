//! Which nodes may keep logs of a space, and where there.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_client::{Client, Reach};
use oleaph_consensus::{NodeId, Peer};
use oleaph_logs::{Moment, Place};
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::place_of;
use tokio::time::Instant;

use super::asking::{Asking, Untold};
use super::question::{Inquiry, Part};

/// How long nobody looks whether a space is still where it was. Nodes keep
/// what it logged there for days, so nothing is lost meanwhile.
const LASTS: Duration = Duration::from_secs(15);

/// What a node told of what it keeps in a place.
pub(super) type Heard<P> = ((NodeId, Place), Result<Vec<P>, Untold>);

/// Where the apps of a space run, and ran lately, with the nodes there.
pub(super) struct Whereabouts {
    here: (Place, Asking),
    /// Where they ran before the space moved.
    before: Vec<(Place, Asking)>,
    /// Why it is not known where that was, if it is not.
    unknown: Option<String>,
    since: Instant,
}

impl Whereabouts {
    /// Of `nodes`, in what each keeps of `space`, which has shards of its own.
    pub(super) fn whole(quic: Quic, nodes: BTreeMap<NodeId, Peer>, space: SpaceId) -> Self {
        Self::new((whole(space), Asking::new(quic, nodes)))
    }

    /// Of `space`, which `client` knows by this id and `name`, by the clock `at`
    /// that moment.
    pub(super) async fn find(
        quic: &Quic,
        client: &Client<Quic, Wall>,
        (space, name): (SpaceId, &SpaceName),
        at: Moment,
    ) -> Self {
        let left = left(client, (space, name), at).await;
        // Only now does the client know where the space is, if it moved.
        let here = place(client, space);
        let mut found = Self::new((here.clone(), Asking::of(quic.clone(), client, space)));
        match left {
            Ok(left) => {
                // It may have come back.
                let elsewhere = left.into_iter().filter(|(place, _)| *place != here);
                let asked =
                    elsewhere.map(|(place, nodes)| (place, Asking::new(quic.clone(), nodes)));
                found.before.extend(asked);
            }
            Err(why) => found.unknown = Some(why),
        }
        found
    }

    fn new(here: (Place, Asking)) -> Self {
        Self {
            here,
            before: Vec::new(),
            unknown: None,
            since: Instant::now(),
        }
    }

    /// Itself, unless it is time to look again by `now`: the space may have
    /// moved, and nodes come and go.
    pub(super) fn lasting(self, now: Instant) -> Option<Self> {
        (now.saturating_duration_since(self.since) < LASTS).then_some(self)
    }

    /// Why there may be nodes that are not known of, if there may.
    pub(super) fn unknown(&self) -> Option<&str> {
        self.unknown.as_deref()
    }

    /// Leaves out where the space was before, but for `places`.
    pub(super) fn only(&mut self, places: &BTreeSet<&Place>) {
        self.before.retain(|(place, _)| places.contains(place));
    }

    /// What each node tells, asked at once what `inquiry` makes of it and its
    /// place. One where the space was before that knows nothing of it any more
    /// is left out.
    pub(super) async fn ask<P: Part + Send>(
        &self,
        inquiry: impl Fn(NodeId, &Place) -> Inquiry + Send + Sync,
    ) -> Vec<Heard<P>> {
        let inquiry = &inquiry;
        let places = self.before.iter().chain([&self.here]);
        let asked = places.map(async |(place, asking)| {
            let told = asking.ask_each(|node| inquiry(node, place)).await;
            told.into_iter()
                .map(|(node, told)| ((node, place.clone()), told))
                .collect::<Vec<_>>()
        });
        let mut heard: Vec<_> = join_all(asked).await.into_iter().flatten().collect();
        heard.retain(|heard| self.counts(heard));
        heard
    }

    /// Whether what a node told is told on: not that it bars this client from
    /// a place where the space is no more.
    fn counts<P>(&self, ((_, place), told): &Heard<P>) -> bool {
        match told {
            Err(Untold::Barred) => *place == self.here.0,
            Ok(_) | Err(_) => true,
        }
    }
}

/// Where the apps of `space` run, by the id `client` knows it by.
fn place(client: &Client<impl Reach, Wall>, space: SpaceId) -> Place {
    client.home(space).map_or_else(
        || whole(space),
        |(shard, tenant)| place_of(shard.get(), &tenant.prefix()),
    )
}

/// Where the apps of `space` run, which has shards of its own.
fn whole(space: SpaceId) -> Place {
    Place::Space(space.get().into())
}

/// Where the apps of `space` ran that it left lately, as of `at`, and who keeps
/// each: nowhere, if it has shards of its own.
async fn left(
    client: &Client<Quic, Wall>,
    (space, name): (SpaceId, &SpaceName),
    at: Moment,
) -> Result<Vec<(Place, BTreeMap<NodeId, Peer>)>, String> {
    let Some((_, tenant)) = client.home(space) else {
        return Ok(Vec::new());
    };
    let second = Duration::from_millis(at.millis()).as_secs();
    let left = client.lodging().left(name, second).await;
    let left = left.map_err(|why| format!("where {name} was before is not known: {why}"))?;
    let place = |shard: ShardId| place_of(shard.get(), &tenant.prefix());
    Ok(left
        .into_iter()
        .map(|(shard, nodes)| (place(shard), nodes))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use oleaph_crypto::NodeSecret;
    use oleaph_logs::{Found, Place};
    use oleaph_net::Endpoint;
    use oleaph_shard::SpaceId;

    use oleaph_consensus::NodeId;

    use super::{Asking, Heard, Untold, Whereabouts};
    use crate::args::looking::Source;

    #[tokio::test]
    async fn where_a_space_was_is_asked_for_a_while() {
        let loopback = "127.0.0.1:0".parse().unwrap();
        let secret = NodeSecret::from_seed([1; 32]);
        let endpoint = Endpoint::bind(loopback, &secret, BTreeMap::new()).unwrap();
        let quic = endpoint.transport();
        let mut found = Whereabouts::whole(quic.clone(), BTreeMap::new(), SpaceId::new(7));
        assert_eq!(found.unknown(), None);
        found.unknown = Some("nobody tells".to_owned());
        assert_eq!(found.unknown(), Some("nobody tells"));

        let before = [1, 2].map(|space| {
            let nobody = Asking::new(quic.clone(), BTreeMap::new());
            (Place::Space(space), nobody)
        });
        found.before.extend(before);
        found.only(&[&Place::Space(2)].into());
        let left: Vec<_> = found.before.iter().map(|(place, _)| place).collect();
        assert_eq!(left, [&Place::Space(2)]);

        let tells = |space, told| ((NodeId::new(1), Place::Space(space)), told);
        let heard: [Heard<(Source, Found)>; 3] = [
            tells(7, Err(Untold::Barred)),
            tells(2, Err(Untold::Barred)),
            tells(2, Err(Untold::Silent("timed out".to_owned()))),
        ];
        let counted = heard.map(|heard| found.counts(&heard));
        assert_eq!(counted, [true, false, true], "it left the second");

        let since = found.since;
        let found = found.lasting(since + Duration::from_secs(14)).unwrap();
        assert!(found.lasting(since + Duration::from_secs(15)).is_none());
    }
}
