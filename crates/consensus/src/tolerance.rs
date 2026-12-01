//! How many members of a Byzantine fault tolerant committee must agree.
//!
//! A committee of `n` members tolerates `f`, the most with `3f + 1 <= n`,
//! that fail in any way. Every rule that counts votes or replies follows
//! from `n` and `f`, and lives here once:
//!
//! - a quorum, `n - f`: any two share an honest member, and the honest
//!   members alone make one;
//! - `f + 1`: enough that one of them is honest;
//! - `2f + 1`: enough that `f + 1` of them are honest.
//!
//! Verus proves each of these for every `n`, not only for the sizes a test
//! or a bounded proof reaches (`verus/README.md` in the repository says
//! how to run it). Only this module is verified; an ordinary build erases
//! the proofs and needs only the `verus!` macro, and the `verify` feature
//! brings in `vstd` for Verus.

#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

verus! {

/// The size of a committee, and what follows from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tolerance {
    /// How many members the committee has; never 0.
    members: usize,
}

/// How many of `n` members may fail: the most `f` with `3f + 1 <= n`.
pub open spec fn faulty(n: int) -> int {
    (n - 1) / 3
}

impl Tolerance {
    /// How many members the committee has, in proofs.
    pub closed spec fn size(self) -> int {
        self.members as int
    }

    /// No committee is empty.
    #[verifier::type_invariant]
    spec fn inhabited(self) -> bool {
        self.members >= 1
    }

    /// The tolerance of a committee of `members`, or `None` when there are
    /// none.
    #[must_use]
    pub const fn of(members: usize) -> (tolerance: Option<Self>)
        ensures
            members == 0 <==> tolerance.is_none(),
            tolerance matches Some(t) ==> t.size() == members,
    {
        if members == 0 {
            None
        } else {
            Some(Self::new(members))
        }
    }

    /// The tolerance of a committee of `members`, at least one.
    const fn new(members: usize) -> (tolerance: Self)
        requires
            members >= 1,
        ensures
            tolerance.size() == members,
    {
        Self { members }
    }

    /// How many members the committee has.
    #[must_use]
    pub const fn members(self) -> (n: usize)
        ensures
            n == self.size(),
            n >= 1,
    {
        proof { use_type_invariant(self); }
        self.members
    }

    /// How many members may fail in any way: the most `f` with
    /// `3f + 1 <= n`.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        reason = "Verus proves it cannot underflow, and `f` rounds down by definition"
    )]
    pub const fn faults(self) -> (f: usize)
        ensures
            f == faulty(self.size()),
            3 * f + 1 <= self.size(),
            self.size() < 3 * f + 4,
    {
        proof { use_type_invariant(self); }
        (self.members - 1) / 3
    }

    /// A quorum, `n - f`: any two quorums share at least `f + 1` members,
    /// so at least one honest member, and the `n - f` honest members alone
    /// make one, so failed members cannot stop the honest ones.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it neither overflows nor underflows"
    )]
    pub const fn quorum(self) -> (q: usize)
        ensures
            q == self.size() - faulty(self.size()),
            q <= self.size(),
            q + q >= self.size() + faulty(self.size()) + 1,
            q >= 2 * faulty(self.size()) + 1,
    {
        proof { use_type_invariant(self); }
        self.members - self.faults()
    }

    /// `f + 1`: enough members that one of them is honest, and few enough
    /// that the honest members alone are as many.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it neither overflows nor underflows"
    )]
    pub const fn one_honest(self) -> (v: usize)
        ensures
            v == faulty(self.size()) + 1,
            v <= self.size() - faulty(self.size()),
    {
        proof { use_type_invariant(self); }
        self.faults() + 1
    }

    /// `2f + 1`: enough members that `f + 1` of them are honest, and few
    /// enough that the honest members alone are as many.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it neither overflows nor underflows"
    )]
    pub const fn honest_majority(self) -> (v: usize)
        ensures
            v == 2 * faulty(self.size()) + 1,
            v <= self.size() - faulty(self.size()),
    {
        proof { use_type_invariant(self); }
        2 * self.faults() + 1
    }
}

} // verus!

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    reason = "the expected counts, in u128 where they could overflow"
)]
mod tests {
    use proptest::prelude::*;

    use super::Tolerance;

    #[track_caller]
    fn of(members: usize) -> Tolerance {
        Tolerance::of(members).unwrap()
    }

    #[test]
    fn sizes_tolerate_a_third() {
        // (n, f, quorum, f + 1, 2f + 1)
        let cases = [
            (1, 0, 1, 1, 1),
            (2, 0, 2, 1, 1),
            (3, 0, 3, 1, 1),
            (4, 1, 3, 2, 3),
            (6, 1, 5, 2, 3),
            (7, 2, 5, 3, 5),
            (10, 3, 7, 4, 7),
            (100, 33, 67, 34, 67),
        ];
        for (n, f, q, one, most) in cases {
            let tolerance = of(n);
            assert_eq!(tolerance.members(), n, "members of {n}");
            assert_eq!(tolerance.faults(), f, "faults of {n}");
            assert_eq!(tolerance.quorum(), q, "quorum of {n}");
            assert_eq!(tolerance.one_honest(), one, "f + 1 of {n}");
            assert_eq!(tolerance.honest_majority(), most, "2f + 1 of {n}");
        }
    }

    #[test]
    fn no_committee_is_empty() {
        assert_eq!(Tolerance::of(0), None);
    }

    #[test]
    fn the_largest_committee_does_not_overflow() {
        // usize::MAX is 3k with k = usize::MAX / 3.
        let k = usize::MAX / 3;
        let largest = of(usize::MAX);
        assert_eq!(largest.faults(), k - 1, "faults");
        assert_eq!(largest.quorum(), 2 * k + 1, "quorum");
        assert_eq!(largest.one_honest(), k, "f + 1");
        assert_eq!(largest.honest_majority(), 2 * k - 1, "2f + 1");
    }

    proptest! {
        /// What Verus proves, checked on the code as it runs.
        #[test]
        fn quorums_intersect_in_an_honest_member(n in 1..=usize::MAX) {
            let tolerance = of(n);
            let wide = |count: usize| u128::try_from(count).unwrap();
            let (n, f, q) = (wide(n), wide(tolerance.faults()), wide(tolerance.quorum()));
            prop_assert!(3 * f < n && n < 3 * f + 4, "f is the most with 3f + 1 <= n");
            prop_assert_eq!(q, n - f, "the honest make a quorum");
            prop_assert!(q - (n - q) > f, "two quorums share f + 1");
            prop_assert!(wide(tolerance.one_honest()) > f, "f + 1 hold an honest one");
            prop_assert!(wide(tolerance.honest_majority()) <= q, "the honest are 2f + 1");
        }
    }
}
