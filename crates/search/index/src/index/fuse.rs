//! Ranking passages by embedding, and fusing rankings.

use std::collections::BTreeMap;

use sextant_index::F32Row;

use super::dense::Dense;

/// The rank a reciprocal-rank fusion adds to every rank, as Cormack et al.
/// set it: it keeps the first few ranks from outweighing the rest.
const SMOOTHING: u32 = 60;

/// What a first place is worth in a fused score, before smoothing.
const UNIT: u32 = 1 << 24;

/// The keys of the `wanted` passages whose embeddings lie nearest `query`
/// by dot product, nearest first (ties by key).
pub(super) fn nearest<'a>(
    passages: impl Iterator<Item = (&'a Vec<u8>, &'a Dense)>,
    query: &[f32],
    wanted: usize,
) -> Vec<Vec<u8>> {
    let mut scored: Vec<(f32, &Vec<u8>)> = passages
        .map(|(key, dense)| (F32Row::new(dense.row()).dot(query), key))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored
        .into_iter()
        .take(wanted)
        .map(|(_, key)| key.clone())
        .collect()
}

/// The `k` best keys of `rankings` (each best first) by reciprocal-rank
/// fusion, with their fused scores: best first, ties by key.
pub(super) fn reciprocal_rank<const N: usize>(
    rankings: [&[Vec<u8>]; N],
    k: usize,
) -> Vec<(Vec<u8>, u32)> {
    let mut fused: BTreeMap<&Vec<u8>, u32> = BTreeMap::new();
    for ranking in rankings {
        for (rank, key) in (1..).zip(ranking) {
            let worth = UNIT
                .checked_div(SMOOTHING.saturating_add(rank))
                .unwrap_or(0);
            let score = fused.entry(key).or_default();
            *score = score.saturating_add(worth);
        }
    }
    let mut ranked: Vec<(Vec<u8>, u32)> = fused
        .into_iter()
        .map(|(key, score)| (key.clone(), score))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(k);
    ranked
}

#[cfg(test)]
mod tests {
    use super::reciprocal_rank;

    fn keys(names: &[&str]) -> Vec<Vec<u8>> {
        names.iter().map(|name| name.as_bytes().to_vec()).collect()
    }

    #[test]
    fn a_key_both_rankings_hold_rises() {
        let fused = reciprocal_rank(
            [keys(&["a", "b"]).as_slice(), keys(&["c", "b"]).as_slice()],
            3,
        );
        let order: Vec<&[u8]> = fused.iter().map(|(key, _)| key.as_slice()).collect();
        assert_eq!(order, [b"b".as_slice(), b"a", b"c"]);
        assert_eq!(fused.first().map(|(_, score)| *score), Some(2 * 270_600));
    }

    #[test]
    fn ties_break_by_key_and_k_cuts() {
        let fused = reciprocal_rank([keys(&["b"]).as_slice(), keys(&["a"]).as_slice()], 1);
        // 2^24 / (60 + 1), rounded down.
        assert_eq!(fused, [(b"a".to_vec(), 275_036)]);
    }
}
