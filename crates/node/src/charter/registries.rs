//! What a console asks of the registry that lists committees, and of the
//! members it lists.

use std::collections::BTreeMap;
use std::path::Path;

use oleaph_bft::dag::Track;
use oleaph_bft::{Committee, Settled};
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_meta::global::{Refusal, Registry};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::{FieldedState, Outcome};

use super::Committees;
use super::registration::Registration;
use super::votes::Credentials;

/// The registration in `file`.
fn registration(file: &Path) -> Result<Registration, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| format!("error: {}: {error}", file.display()))?;
    Registration::parse(&text).map_err(|error| format!("error: {}: {error}", file.display()))
}

/// The lines this node signs of the registration in `file`: as a member
/// of the shard's committee, and of the registry's.
pub(crate) fn vouch(committees: &Committees, credentials: &Credentials, file: &Path) -> String {
    let registration = match registration(file) {
        Ok(registration) => registration,
        Err(error) => return error,
    };
    let endorsed = registration
        .shard()
        .and_then(|shard| committees.get(&shard))
        .and_then(|replica| registration.endorse(replica, credentials))
        .map(|signed| signed.unwrap_or_else(|error| format!("error: {error}")));
    let registry = committees.get(&registration.registry());
    let vouched = registry.and_then(|replica| registration.vouch(replica));
    let vouched =
        vouched.map(|signed| signed.unwrap_or_else(|rejection| format!("error: {rejection}")));
    let mut lines: Vec<String> = [endorsed, vouched].into_iter().flatten().collect();
    let domain = |shard| {
        committees
            .get(&shard)
            .map(|replica| replica.vouchers().domain())
    };
    lines.extend(registration.statement(domain).map(|statement| {
        format!(
            "# for its operator: oleaph operator sign <secret> {}",
            statement.iter().fold(String::new(), |mut text, byte| {
                // Writing to a string does not fail.
                let _written = std::fmt::Write::write_fmt(&mut text, format_args!("{byte:02x}"));
                text
            })
        )
    }));
    if lines.is_empty() {
        "error: this node signs none of it".to_owned()
    } else {
        lines.join("\n")
    }
}

/// Submits the registration in `file` to the registry through this
/// node's replica of it, and waits until the registry decides it.
pub(crate) async fn register(committees: &Committees, file: &Path) -> String {
    let registration = match registration(file) {
        Ok(registration) => registration,
        Err(error) => return error,
    };
    let Some(replica) = committees.get(&registration.registry()) else {
        return format!("error: no replica of {} here", registration.registry());
    };
    let mutation = match registration.mutation() {
        Ok(mutation) => mutation,
        Err(error) => return format!("error: {}: {error}", file.display()),
    };
    let command = match mutation.encode() {
        Ok(command) => command,
        Err(error) => return format!("error: {error}"),
    };
    match replica.issue(command).await {
        Ok(Settled::Applied(Applied::Data(Outcome::Committed(_)))) => {
            let version = replica.read(|state| Registry::version(state.kv())).await;
            match version {
                Ok(Ok(version)) => format!("ok: the registry is at version {version}"),
                Ok(Err(refusal)) => format!("error: {refusal}"),
                Err(error) => format!("error: {error}"),
            }
        }
        Ok(Settled::Disallowed(disallowed)) => format!("error: {disallowed}"),
        Ok(other) => format!("error: the registration settled as {other:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// Every shard the registry that `shard` keeps records, as this node's
/// replica of it decided.
pub(crate) async fn registry(committees: &Committees, shard: ShardId) -> String {
    let Some(replica) = committees.get(&shard) else {
        return format!("error: no replica of {shard} here");
    };
    match replica
        .read(|state| Registry::recorded_shards(state.kv()))
        .await
    {
        Ok(Ok(shards)) if shards.is_empty() => "none recorded".to_owned(),
        Ok(Ok(shards)) => shards
            .iter()
            .map(|(id, standing)| {
                format!(
                    "{id} {} domain {} members {}",
                    standing.epoch(),
                    standing.vouchers().domain(),
                    listening(standing.peers())
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Ok(Err(refusal)) => format!("error: {refusal}"),
        Err(error) => format!("error: {error}"),
    }
}

/// For each member of each of `committees`, how many of its own last
/// turns it missed, of how many it had, such as `s40 1 missed 0 of 12`.
pub(crate) fn turns(committees: &Committees) -> String {
    committees
        .iter()
        .flat_map(|(shard, replica)| {
            replica.tracks().into_iter().map(move |(member, track)| {
                format!(
                    "{shard} {} missed {} of {}",
                    member.get(),
                    track.missed(),
                    track.turns()
                )
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// For each member of each of `committees` to replace, by what the
/// registry that `registry` keeps requires, how it lapsed and the standby
/// node to seat in its place, such as
/// `s40 4 stopped: replace with 5@127.0.0.1:7005`.
pub(crate) async fn replacements(committees: &Committees, registry: ShardId) -> String {
    let Some(keeper) = committees.get(&registry) else {
        return format!("error: no replica of {registry} here");
    };
    let mut lines = Vec::new();
    for (shard, replica) in committees {
        let tracks = replica.tracks();
        let committee = replica.vouchers().committee().clone();
        match keeper
            .read(move |state| replacing(state.kv(), &tracks, &committee))
            .await
        {
            Ok(Ok(found)) => lines.extend(found.into_iter().map(|line| format!("{shard} {line}"))),
            Ok(Err(refusal)) => return format!("error: {refusal}"),
            Err(error) => return format!("error: {error}"),
        }
    }
    if lines.is_empty() {
        "none to replace".to_owned()
    } else {
        lines.join("\n")
    }
}

/// The members of `committee` to replace by `tracks`, their own last
/// turns, as the registry in `kv` judges them, each with how it lapsed
/// and the standby node to seat in its place.
fn replacing(
    kv: &FieldedState,
    tracks: &BTreeMap<NodeId, Track>,
    committee: &Committee,
) -> Result<Vec<String>, Refusal> {
    let assessment = Registry::requirements(kv)?.lapses().assess(tracks);
    let mut lines = Vec::new();
    for (how, members) in [
        ("stopped", assessment.stopped()),
        ("lapsed", assessment.lapsed()),
    ] {
        for member in members {
            let with = Registry::replacement(kv, committee, *member)?.map_or_else(
                || "no standby node fits".to_owned(),
                |successor| {
                    let listening = successor.listening();
                    format!(
                        "replace with {}@{}",
                        listening.node().get(),
                        listening.peer().addr()
                    )
                },
            );
            lines.push(format!("{} {how}: {with}", member.get()));
        }
    }
    Ok(lines)
}

/// Each of `peers` as its node and where it listens, such as
/// `1@127.0.0.1:7001`.
pub(crate) fn listening(peers: &BTreeMap<NodeId, Peer>) -> String {
    peers
        .iter()
        .map(|(node, peer)| format!("{}@{}", node.get(), peer.addr()))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::{KeyPurpose, NodeSecret};

    use super::replacing;

    #[test]
    fn a_member_that_stopped_is_shown_with_its_replacement() {
        let keys = (1..=4)
            .map(|id| {
                let key = NodeSecret::from_seed([id; 32]).public_key(KeyPurpose::Enrolment);
                (NodeId::new(u64::from(id)), key)
            })
            .collect();
        let committee = oleaph_bft::Committee::new(keys).unwrap();
        let kept = oleaph_bft::dag::Track::new(20, 0).unwrap();
        let mut tracks: BTreeMap<NodeId, oleaph_bft::dag::Track> =
            (1..=3).map(|id| (NodeId::new(id), kept)).collect();
        let kv = oleaph_storage::FieldedState::default();
        assert_eq!(replacing(&kv, &tracks, &committee), Ok(Vec::new()), "none");
        let _stopped = tracks.insert(
            NodeId::new(4),
            oleaph_bft::dag::Track::new(5, 0b111).unwrap(),
        );
        assert_eq!(
            replacing(&kv, &tracks, &committee),
            Ok(vec!["4 stopped: no standby node fits".to_owned()]),
            "a registry that records no node"
        );
    }
}
