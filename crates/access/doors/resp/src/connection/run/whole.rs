//! Commands that read much of what a name holds, or of the keyspace.

use std::collections::BTreeSet;

use oleaph_client::Ranking;
use oleaph_storage::{End, Span, group};

use super::fetch::{Fetch, weighed};
use crate::command::{Ask, Combine, Gathered, Reading, Sample, Whole};
use crate::connection::{plan, unexpected};
use crate::keyspace::Keyspace;
use crate::part;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// The most pages `KEYS` reads, about a gigabyte of keys and values:
/// past them it refuses, and the client should page with `SCAN`.
pub(in crate::connection) const MOST_PAGES: usize = 1 << 10;

/// `HGETALL` and its kin: every key of the Redis key `name`, read as
/// one range at one version, so its kinds and fields agree.
pub(super) async fn whole<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    whole: Whole,
) -> Result<Reply, Refusal> {
    let fields = members(fetch, name, part::Kind::Hash).await?.into_iter();
    Ok(match whole {
        Whole::Pairs => Reply::Map(
            fields
                .map(|(field, value)| (Reply::Bulk(field), Reply::Bulk(value)))
                .collect(),
        ),
        Whole::Fields => Reply::Array(fields.map(|(field, _)| Reply::Bulk(field)).collect()),
        Whole::Values => Reply::Array(fields.map(|(_, value)| Reply::Bulk(value)).collect()),
    })
}

/// `SMEMBERS` and its kin: the sets `names` name, combined as `combine`
/// says, refused when a name holds another kind.
pub(super) async fn gather<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    names: &[Vec<u8>],
    combine: Combine,
    gathered: Gathered,
) -> Result<Reply, Refusal> {
    let members = combined(fetch, names, combine).await?;
    if let Gathered::Sample(Sample::Repeated(times)) = gathered {
        // It tells the same members again and again.
        let longest = members.iter().map(Vec::len).max().unwrap_or(0);
        let times = usize::try_from(times).unwrap_or(usize::MAX);
        fetch.add(weighed(std::iter::once(longest)).saturating_mul(times))?;
    }
    Ok(plan::reply_gathered(members, gathered))
}

/// The members of the sets `names` name, each read whole, combined as
/// `combine` says.
pub(super) async fn combined<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    names: &[Vec<u8>],
    combine: Combine,
) -> Result<BTreeSet<Vec<u8>>, Refusal> {
    let mut sets = Vec::with_capacity(names.len());
    for name in names {
        let members = members(fetch, name, part::Kind::Set).await?;
        sets.push(members.into_iter().map(|(member, _)| member).collect());
    }
    Ok(plan::combined(combine, sets))
}

/// Each member of what `name` holds of `kind`, a kind with a head,
/// and its value, read as a range at one version: none when `name`
/// holds nothing, refused when it holds another kind.
async fn members<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    kind: part::Kind,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
    let span = Span::new(group::prefix(name), End::Before(group::end(name)))
        .ok_or_else(|| unexpected(None))?;
    let entries = fetch.range(&span).await?;
    let members = kind.members(name).ok_or_else(|| unexpected(None))?;
    let others: Vec<_> = part::others(name, kind).collect();
    if entries.iter().any(|(key, _)| others.contains(key)) {
        return Err(Refusal::WrongType);
    }
    if !entries.iter().any(|(key, _)| key == members.head()) {
        return Ok(Vec::new());
    }
    Ok(entries
        .into_iter()
        .filter_map(|(key, value)| {
            let member = key.strip_prefix(members.prefix())?.to_vec();
            Some((member, value))
        })
        .collect())
}

/// `ZRANGE` and its kin: a read of the sorted set `name` names by rank
/// or score, at one version, refused when `name` holds another kind.
pub(super) async fn ranking<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    ask: Ask,
    reading: Reading,
) -> Result<Reply, Refusal> {
    let others = part::others(name, part::Kind::Sorted);
    let ranking = Ranking::new(part::scores(name), ask).refusing(others);
    plan::reply_found(fetch.rank(&ranking).await?, reading)
}

/// The Redis keys a page of the keyspace tells of, from `start` on, that
/// `admits` admits by their names and what they hold, and where the next page
/// starts.
pub(in crate::connection) async fn page<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    start: &[u8],
    admits: impl Fn(&[u8], part::Kind) -> bool,
) -> Result<(Vec<Reply>, Option<Vec<u8>>), Refusal> {
    let (entries, next) = fetch.page(start).await?.into_parts();
    let names: Vec<_> = entries
        .into_iter()
        .filter_map(|(key, _)| part::named(&key))
        .filter(|(name, held)| admits(name, *held))
        .map(|(name, _)| name)
        .collect();
    fetch.add(weighed(names.iter().map(Vec::len)))?;
    Ok((names.into_iter().map(Reply::Bulk).collect(), next))
}

/// `KEYS`: the names of all keys that match `pattern`.
pub(in crate::connection) async fn keys<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    pattern: &Pattern,
) -> Result<Reply, Refusal> {
    let mut keys = Vec::new();
    let mut start = Vec::new();
    for _ in 0..MOST_PAGES {
        let (names, next) = page(fetch, &start, |name, _| pattern.matches(name)).await?;
        keys.extend(names);
        let Some(next) = next else {
            return Ok(Reply::Array(keys));
        };
        start = next;
    }
    Err(Refusal::TooManyKeys(MOST_PAGES))
}
