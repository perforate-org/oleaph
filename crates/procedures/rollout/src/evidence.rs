//! Whether a new version fails more people than the one before it.

#![expect(
    clippy::float_arithmetic,
    reason = "evidence is a product of ratios, and a rounding error hardly changes it"
)]

use oleaph_cohort::{Failing, Share};

/// How many times as likely as others whoever gets the new version may be to
/// fail, if it is worse. The last stands for a version before that fails
/// nobody.
///
/// One that is a little worse takes many people to tell from one that is not,
/// and one that is much worse only few. Each of these is best at telling its
/// own kind, and together they lose little to the best of them.
const WORSE: [f64; 8] = [1.5, 2.0, 3.0, 5.0, 10.0, 30.0, 100.0, f64::INFINITY];

/// The evidence that a new version of an app fails people whom the version
/// before would not have failed.
///
/// Were both alike, whoever fails would have the new version as often as
/// anybody has: at a share of 5%, one in 20. Each person who fails multiplies
/// the evidence by how much likelier it was that they had the version they
/// had, were the new one worse. So if both are alike, the evidence stays the
/// same on average, and the chance that it ever reaches 1,000 is 1 in 1,000 at
/// most, however often one looks (Ville's inequality). That holds from step
/// to step too, though the share grows.
///
/// It counts people, each once in a rollout, as a single broken device can
/// fail any number of times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Evidence {
    /// The logarithm of what each of [`WORSE`] would give.
    each: [f64; WORSE.len()],
    /// How many people the new version failed in the shadow.
    shadowed: u32,
}

impl Evidence {
    /// How strong the evidence is that stops a version.
    const ENOUGH: f64 = 1_000.0;

    /// None yet.
    pub const NONE: Self = Self {
        each: [0.0; WORSE.len()],
        shadowed: 0,
    };

    /// How many people a version has to fail in the shadow to be stopped.
    ///
    /// Each is one whose request the version before answered on the same
    /// data, twice. So one is evidence enough that it fails something, and
    /// the others that it is not one person's data alone.
    const SHADOWED: u32 = 3;

    /// That of everyone whom `failing` counts.
    #[must_use]
    pub fn of(failing: &Failing) -> Self {
        let counts = failing.counts().into_iter();
        counts.fold(Self::NONE, |all, (share, failed)| all.and(share, failed))
    }

    /// The evidence with that of more people who failed for the first time,
    /// while `share` of all got the new version: `new` who got it, and `old`
    /// who did not. While nobody gets it, those are of the shadow. Once
    /// everybody does, failures tell nothing.
    #[must_use]
    pub fn and(self, share: Share, (new, old): (u32, u32)) -> Self {
        if share == Share::EVERYBODY {
            return self;
        }
        if share == Share::NOBODY {
            let shadowed = self.shadowed.saturating_add(new);
            return Self { shadowed, ..self };
        }
        let share = f64::from(share.hundredths()) / f64::from(Share::EVERYBODY.hundredths());
        let mut each = self.each;
        for (total, worse) in each.iter_mut().zip(WORSE) {
            // Of those who fail, so many have the new version if it is so
            // much worse.
            let of_new = (share + (1.0 - share) / worse).recip() * share;
            *total += times(new, (of_new / share).ln())
                + times(old, ((1.0 - of_new) / (1.0 - share)).ln());
        }
        Self { each, ..self }
    }

    /// How many times likelier what was seen is if the new version is worse.
    #[must_use]
    pub fn factor(&self) -> f64 {
        let kinds = f64::from(u8::try_from(WORSE.len()).unwrap_or(u8::MAX));
        self.each.iter().map(|total| total.exp()).sum::<f64>() / kinds
    }

    /// Whether it is enough to stop the new version.
    #[must_use]
    pub fn is_enough(&self) -> bool {
        self.shadowed >= Self::SHADOWED || self.factor() >= Self::ENOUGH
    }
}

/// `count` times `of`: nothing, for none, however large `of` is.
fn times(count: u32, of: f64) -> f64 {
    if count == 0 {
        return 0.0;
    }
    f64::from(count) * of
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::*;

    fn share(text: &str) -> Share {
        text.parse().unwrap()
    }

    /// How many people must fail, all with the new version, to stop it.
    fn stopped_after(at: &str) -> u32 {
        let stops = |new: &u32| Evidence::NONE.and(share(at), (*new, 0)).is_enough();
        (1..100).find(stops).unwrap()
    }

    /// Numbers that look random, from 0 to 1.
    struct Random(u64);

    impl Random {
        fn draw(&mut self) -> f64 {
            // xorshift64*
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            let number = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40;
            f64::from(u32::try_from(number).unwrap()) / f64::from(1_u32 << 24)
        }
    }

    /// Of `runs` rollouts where the new version is `worse` times as likely to
    /// fail someone, how many people failed until each stopped, if it did
    /// before `most` had at each step.
    fn stops(worse: f64, steps: &[&str], most: usize, runs: u64) -> Vec<Option<u32>> {
        let run = |seed: u64| {
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut evidence = Evidence::NONE;
            let at = steps
                .iter()
                .flat_map(|at| std::iter::repeat_n(share(at), most));
            let last = at.zip(1..).find(|(at, _)| {
                let of_all = f64::from(at.hundredths()) / 10_000.0;
                let of_failing = of_all * worse / of_all.mul_add(worse - 1.0, 1.0);
                let new = random.draw() < of_failing;
                evidence = evidence.and(*at, (u32::from(new), u32::from(!new)));
                evidence.is_enough()
            });
            last.map(|(_, failed)| failed)
        };
        (1..=runs).map(run).collect()
    }

    #[test]
    fn whoever_was_failed_is_evidence_at_the_share_of_then() {
        // One person at a share of 5%, and three of 50%, whoever of
        // them got the new version.
        let mut out = 1_u64.to_le_bytes().to_vec();
        out.extend_from_slice(&4_u32.to_le_bytes());
        for (name, at) in [(1_u8, "5%"), (2, "50%"), (3, "50%"), (4, "50%")] {
            out.extend_from_slice(&[name; 16]);
            share(at).encode(&mut out);
        }
        out.extend_from_slice(&0_u32.to_le_bytes());
        let failing = Failing::decode(&mut Reader::new(&out)).unwrap();
        let counts: Vec<_> = failing.counts().into_iter().collect();
        let [(few, one), (half, three)] = counts.as_slice() else {
            panic!("two shares: {counts:?}");
        };
        let expected = Evidence::NONE.and(*few, *one).and(*half, *three);
        assert_eq!(Evidence::of(&failing), expected);
        assert_ne!(expected, Evidence::NONE);
        assert_eq!(Evidence::of(&Failing::new(1)), Evidence::NONE);
    }

    //= docs/apps.md#in-the-shadow
    //# Once requests of 3 people do, the new version is taken back.
    #[test]
    fn three_in_the_shadow_stop_one() {
        let shadowed = |new, old| Evidence::NONE.and(Share::NOBODY, (new, old));
        assert!(!shadowed(2, 100).is_enough());
        assert!(shadowed(3, 0).is_enough());
        assert!(shadowed(2, 0).and(Share::NOBODY, (1, 0)).is_enough());
        let later = shadowed(3, 0).and(share("50%"), (0, 9));
        assert!(later.is_enough(), "what was seen stays so");
    }

    //= docs/apps.md#when-it-stops-by-itself
    //# When only the new one fails, this takes 3 people at 5%, 6 at 25% and
    //# 12 at 50%.
    #[test]
    fn one_that_alone_fails_is_stopped_after_a_few() {
        assert_eq!(["5%", "25%", "50%"].map(stopped_after), [3, 6, 12]);
    }

    /// How much more likely one who fails is to have the new version, or the
    /// old one, by hand: the mean over all of [`WORSE`].
    #[test]
    fn one_who_fails_is_evidence_by_how_likely_that_was() {
        for (at, of_new, of_old) in [("50%", 1.679_233, 0.320_767), ("25%", 2.753_764, 0.415_412)] {
            for (failed, by_hand) in [((1, 0), of_new), ((0, 1), of_old)] {
                let factor = Evidence::NONE.and(share(at), failed).factor();
                assert!((factor - by_hand).abs() < 1e-5, "{at} {failed:?}: {factor}");
            }
        }
    }

    //= docs/apps.md#when-it-stops-by-itself
    //# Two versions that are alike are confused once in 1,000 rollouts at
    //# most.
    #[test]
    fn two_that_are_alike_are_hardly_ever_told_apart() {
        let stopped = stops(1.0, &["5%", "25%", "50%"], 300, 4_000);
        let wrong = stopped.iter().flatten().count();
        // 1 in 1,000 at most, and some luck.
        assert!(wrong <= 10, "{wrong} of 4000");
    }

    #[test]
    fn one_that_is_worse_is_stopped_the_sooner_the_worse_it_is() {
        let median = |worse: f64, at: &str| {
            let mut after = stops(worse, &[at], 2_000, 201);
            after.sort_by_key(|after| after.unwrap_or(u32::MAX));
            after[100].unwrap()
        };
        for (worse, at, most) in [
            (10.0, "5%", 25),
            (3.0, "5%", 180),
            (2.0, "25%", 180),
            (2.0, "50%", 160),
        ] {
            let after = median(worse, at);
            assert!(after <= most, "{worse} at {at}: {after}");
        }
    }

    #[test]
    fn what_was_seen_counts_alike_in_any_order_and_at_every_step() {
        let [few, half] = ["5%", "50%"].map(share);
        let one = Evidence::NONE.and(few, (1, 2)).and(half, (3, 0));
        let other = Evidence::NONE
            .and(half, (1, 0))
            .and(few, (0, 2))
            .and(half, (2, 0))
            .and(few, (1, 0));
        assert!((one.factor() / other.factor() - 1.0).abs() < 1e-9);
        assert!(one.factor() > Evidence::NONE.and(few, (1, 2)).factor());
    }

    #[test]
    fn nothing_is_told_by_none_who_fail_or_by_a_share_that_compares_none() {
        assert!((Evidence::NONE.factor() - 1.0).abs() < 1e-9);
        assert_eq!(Evidence::NONE.and(share("5%"), (0, 0)), Evidence::NONE);
        let every = Evidence::NONE.and(Share::EVERYBODY, (50, 50));
        assert_eq!(every, Evidence::NONE);
        let nobody = Evidence::NONE.and(Share::NOBODY, (0, 50));
        assert_eq!(nobody, Evidence::NONE, "all got the old one");
        let of_old = Evidence::NONE.and(share("5%"), (0, 100));
        assert!(of_old.factor() < 1.0, "it speaks against it");
    }
}
