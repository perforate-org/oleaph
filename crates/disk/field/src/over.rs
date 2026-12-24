//! Keys in order laid over others.

use std::cmp::Ordering;

/// The keys of `under` and of `upper`, each in the order of their keys, in
/// that order: a key of both holds what `upper` says.
pub(crate) fn over<K: Ord, T>(
    under: impl IntoIterator<Item = (K, T)>,
    upper: impl IntoIterator<Item = (K, T)>,
) -> impl Iterator<Item = (K, T)> {
    let (mut under, mut upper) = (under.into_iter().peekable(), upper.into_iter().peekable());
    std::iter::from_fn(move || {
        let (Some((low, _)), Some((high, _))) = (under.peek(), upper.peek()) else {
            return upper.next().or_else(|| under.next());
        };
        match low.cmp(high) {
            Ordering::Less => under.next(),
            Ordering::Equal => {
                let _covered = under.next();
                upper.next()
            }
            Ordering::Greater => upper.next(),
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::over;

    proptest! {
        #[test]
        fn a_key_holds_what_was_laid_over_it(
            under: BTreeMap<u8, u8>,
            upper: BTreeMap<u8, u8>,
        ) {
            let mut both = under.clone();
            both.extend(&upper);
            prop_assert!(over(under, upper).eq(both));
        }
    }
}
