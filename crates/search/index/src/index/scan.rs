//! Scoring the codes of all the passages to look among, the most work of a
//! search by meaning.

use sextant_index::{U4Query, U4Row};

/// Each of `codes`' dot product with `query`, before what it is the code of.
pub(super) fn scored<'c, T>(
    codes: impl Iterator<Item = (T, U4Row<'c>)>,
    query: &U4Query,
) -> Vec<(f32, T)> {
    let most = codes.size_hint().1.unwrap_or_default();
    let mut scored = Vec::with_capacity(most);
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        #[expect(
            unsafe_code,
            reason = "the compiler cannot see that the processor was asked"
        )]
        // SAFETY: the processor has AVX2, all that calling it takes.
        unsafe {
            score_avx2(codes, query, &mut scored);
        }
        return scored;
    }
    scored.extend(codes.map(|(of, code)| (code.dot(query), of)));
    scored
}

/// Adds to `scored` what [`scored`] gives, on a processor with AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn score_avx2<'c, T>(
    codes: impl Iterator<Item = (T, U4Row<'c>)>,
    query: &U4Query,
    scored: &mut Vec<(f32, T)>,
) {
    for (of, code) in codes {
        scored.push((code.dot_avx2(query), of));
    }
}
