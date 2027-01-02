//! How many members of a Byzantine fault tolerant committee must agree.
//!
//! A committee of `n` members tolerates `f` that fail in any way: the most
//! with `3f + 1 <= n`, or fewer where it is set so, which leaves its fast
//! path more votes to spare. Every rule that counts votes or replies follows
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

/// The size of a committee and the faults it is set to tolerate, and what
/// follows from them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tolerance {
    /// How many members the committee has; never 0.
    members: usize,
    /// How many of them may fail in any way; `3 * faults + 1 <= members`.
    faults: usize,
}

/// How many of `n` members may fail at most: the most `f` with
/// `3f + 1 <= n`.
pub open spec fn faulty(n: int) -> int {
    (n - 1) / 3
}

impl Tolerance {
    /// How many members the committee has, in proofs.
    pub closed spec fn size(self) -> int {
        self.members as int
    }

    /// How many members may fail, in proofs.
    pub closed spec fn tolerated(self) -> int {
        self.faults as int
    }

    /// No committee is empty, and none tolerates a third of its members.
    #[verifier::type_invariant]
    spec fn sound(self) -> bool {
        self.members >= 1 && 3 * self.faults + 1 <= self.members
    }

    /// The tolerance of a committee of `members` for as many faults as it
    /// can tolerate, or `None` when there are no members.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        reason = "Verus proves it cannot underflow, and `f` rounds down by definition"
    )]
    pub const fn of(members: usize) -> (tolerance: Option<Self>)
        ensures
            members == 0 <==> tolerance.is_none(),
            tolerance matches Some(t) ==> t.size() == members && t.tolerated() == faulty(
                members as int,
            ),
    {
        if members == 0 {
            None
        } else {
            Some(Self::new(members, (members - 1) / 3))
        }
    }

    /// The tolerance of a committee of `members` for `faults` of them, or
    /// `None` when there are no members or they cannot tolerate as many:
    /// when `3 * faults + 1 > members`. A committee that tolerates fewer
    /// than it could has more votes to spare on its fast path
    /// ([`Tolerance::spare`]).
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        reason = "Verus proves it cannot underflow, and the bound rounds down by definition"
    )]
    pub const fn with_faults(members: usize, faults: usize) -> (tolerance: Option<Self>)
        ensures
            (members == 0 || 3 * faults + 1 > members) <==> tolerance.is_none(),
            tolerance matches Some(t) ==> t.size() == members && t.tolerated() == faults,
    {
        if members == 0 || faults > (members - 1) / 3 {
            None
        } else {
            Some(Self::new(members, faults))
        }
    }

    /// The tolerance of a committee of `members`, at least one, for
    /// `faults`, fewer than a third.
    const fn new(members: usize, faults: usize) -> (tolerance: Self)
        requires
            members >= 1,
            3 * faults + 1 <= members,
        ensures
            tolerance.size() == members,
            tolerance.tolerated() == faults,
    {
        Self { members, faults }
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

    /// How many members may fail in any way: fewer than a third, and of
    /// a committee made by [`Tolerance::of`] the most that are.
    #[must_use]
    pub const fn faults(self) -> (f: usize)
        ensures
            f == self.tolerated(),
            3 * f + 1 <= self.size(),
            f <= faulty(self.size()),
    {
        proof { use_type_invariant(self); }
        self.faults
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
            q == self.size() - self.tolerated(),
            q <= self.size(),
            q + q >= self.size() + self.tolerated() + 1,
            q >= 2 * self.tolerated() + 1,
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
            v == self.tolerated() + 1,
            v <= self.size() - self.tolerated(),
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
            v == 2 * self.tolerated() + 1,
            v <= self.size() - self.tolerated(),
    {
        proof { use_type_invariant(self); }
        2 * self.faults() + 1
    }

    /// `p`, the fast votes a fast path does without: the most with
    /// `3f + 2p <= n + 1`, and no more than `f`. Votes of `n - p`
    /// finalize a block in one round trip; more than `f + p` unlock it.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::manual_div_ceil,
        reason = "Verus proves it neither overflows nor underflows, p rounds down by definition, and Verus has no `div_ceil`"
    )]
    pub const fn spare(self) -> (p: usize)
        ensures
            p == self.spare_spec(),
            p <= self.tolerated(),
            3 * self.tolerated() + 2 * p <= self.size() + 1,
            self.tolerated() == p || self.size() + 1 < 3 * self.tolerated() + 2 * p + 2,
    {
        proof { use_type_invariant(self); }
        let f = self.faults();
        // With no faults the most is 0, and `members + 1` may overflow.
        if f == 0 {
            return 0;
        }
        let most = (self.members - 3 * f + 1) / 2;
        if most < f { most } else { f }
    }

    /// `n - p`: the fast votes that finalize a block in one round trip.
    /// They are a quorum, so they notarize it too, and more than `f + p`,
    /// so they unlock it.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it neither overflows nor underflows"
    )]
    pub const fn fast_quorum(self) -> (v: usize)
        ensures
            v == self.size() - self.spare_spec(),
            v >= self.size() - self.tolerated(),
            v >= self.tolerated() + self.spare_spec() + 1,
            v <= self.size(),
    {
        proof { use_type_invariant(self); }
        self.members - self.spare()
    }

    /// `f + p + 1`: the fast votes that unlock a block. A block that
    /// `n - p` cast a fast vote for leaves fewer to every other block of
    /// its view, since each honest member casts one: of `n - f` honest
    /// ones, `n - p - f` cast it for that block, and the rest with the
    /// faulty ones are `f + p`. And the honest alone unlock one: should a
    /// faulty top proposer split them between two blocks, its proposals
    /// count for both, and `n - f + 2` votes leave more than `f + p` to
    /// one side or the other.
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it neither overflows nor underflows"
    )]
    pub const fn unlocking(self) -> (v: usize)
        ensures
            v == self.tolerated() + self.spare_spec() + 1,
            (self.size() - self.spare_spec() - self.tolerated()) + (v - self.tolerated())
                > self.size() - self.tolerated(),
            v <= self.size() - self.tolerated(),
            self.size() - self.tolerated() + 2 >= 2 * v - 1,
    {
        proof { use_type_invariant(self); }
        self.faults() + self.spare() + 1
    }

    /// `p`, in proofs.
    pub open spec fn spare_spec(self) -> int {
        let f = self.tolerated();
        let most = (self.size() - 3 * f + 1) / 2;
        if most < f { most } else { f }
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
    fn fast_paths_do_without_a_vote_at_3f_plus_1() {
        // (n, p, n - p, f + p + 1)
        let cases = [
            (1, 0, 1, 1),
            (3, 0, 3, 1),
            (4, 1, 3, 3),
            (5, 1, 4, 3),
            (6, 1, 5, 3),
            (7, 1, 6, 4),
            (9, 2, 7, 5),
            (10, 1, 9, 5),
            (13, 1, 12, 6),
            (21, 2, 19, 9),
        ];
        for (n, p, fast, unlocking) in cases {
            let tolerance = of(n);
            assert_eq!(tolerance.spare(), p, "p of {n}");
            assert_eq!(tolerance.fast_quorum(), fast, "n - p of {n}");
            assert_eq!(tolerance.unlocking(), unlocking, "f + p + 1 of {n}");
        }
    }

    #[test]
    fn no_committee_is_empty() {
        assert_eq!(Tolerance::of(0), None);
        assert_eq!(Tolerance::with_faults(0, 0), None);
    }

    #[test]
    fn fewer_faults_spare_more_fast_votes() {
        // (n, f, p, quorum, n - p, f + p + 1)
        let cases = [
            (4, 1, 1, 3, 3, 3),
            (4, 0, 0, 4, 4, 1),
            (9, 2, 2, 7, 7, 5),
            (15, 4, 2, 11, 13, 7),
            (19, 4, 4, 15, 15, 9),
            (35, 9, 4, 26, 31, 14),
            (37, 12, 1, 25, 36, 14),
            (37, 10, 4, 27, 33, 15),
        ];
        for (n, f, p, q, fast, unlocking) in cases {
            let tolerance = Tolerance::with_faults(n, f).unwrap();
            assert_eq!(tolerance.members(), n, "members of {n}, {f}");
            assert_eq!(tolerance.faults(), f, "faults of {n}, {f}");
            assert_eq!(tolerance.spare(), p, "p of {n}, {f}");
            assert_eq!(tolerance.quorum(), q, "quorum of {n}, {f}");
            assert_eq!(tolerance.fast_quorum(), fast, "n - p of {n}, {f}");
            assert_eq!(tolerance.unlocking(), unlocking, "f + p + 1 of {n}, {f}");
        }
    }

    #[test]
    fn no_committee_tolerates_a_third() {
        assert_eq!(Tolerance::with_faults(3, 1), None);
        assert_eq!(Tolerance::with_faults(6, 2), None);
        assert_eq!(Tolerance::with_faults(usize::MAX, usize::MAX), None);
        assert_eq!(Tolerance::with_faults(7, 2), Tolerance::of(7));
        assert_eq!(Tolerance::with_faults(1, 0), Tolerance::of(1));
    }

    #[test]
    fn the_largest_committee_without_faults_spares_none() {
        let largest = Tolerance::with_faults(usize::MAX, 0).unwrap();
        assert_eq!(largest.spare(), 0, "p");
        assert_eq!(largest.fast_quorum(), usize::MAX, "n - p");
        assert_eq!(largest.unlocking(), 1, "f + p + 1");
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
        fn quorums_intersect_in_an_honest_member(n in 1..=usize::MAX, fewer in 0..=usize::MAX) {
            let most = of(n);
            let wide = |count: usize| u128::try_from(count).unwrap();
            prop_assert!(
                3 * wide(most.faults()) < wide(n) && wide(n) < 3 * wide(most.faults()) + 4,
                "f is the most with 3f + 1 <= n"
            );
            prop_assert_eq!(Tolerance::with_faults(n, most.faults()), Some(most));
            prop_assert_eq!(Tolerance::with_faults(n, most.faults() + 1), None);
            let tolerance = Tolerance::with_faults(n, fewer % (most.faults() + 1)).unwrap();
            let (n, f, q) = (wide(n), wide(tolerance.faults()), wide(tolerance.quorum()));
            prop_assert!(3 * f < n, "f is fewer than a third");
            prop_assert_eq!(q, n - f, "the honest make a quorum");
            prop_assert!(q - (n - q) > f, "two quorums share f + 1");
            prop_assert!(wide(tolerance.one_honest()) > f, "f + 1 hold an honest one");
            prop_assert!(wide(tolerance.honest_majority()) <= q, "the honest are 2f + 1");
            let (p, fast, unlocking) =
                (wide(tolerance.spare()), wide(tolerance.fast_quorum()), wide(tolerance.unlocking()));
            prop_assert!(p <= f && 3 * f + 2 * p <= n + 1, "p fits n");
            prop_assert!(p == f || n + 1 < 3 * f + 2 * p + 2, "p is the most that fits");
            prop_assert_eq!(fast, n - p, "the fast quorum");
            prop_assert!(fast >= q && fast >= unlocking, "a fast quorum notarizes and unlocks");
            prop_assert!((fast - f) + (unlocking - f) > n - f, "a fast quorum leaves no other unlocked");
            prop_assert!(unlocking <= q && n - f + 2 >= 2 * unlocking - 1, "the honest unlock a block");
        }
    }
}
