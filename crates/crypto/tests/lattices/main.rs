//! ML-DSA signatures judged by several implementations at once: this crate,
//! the copy of `libcrux-ml-dsa` in `vendor` that it checks with, by each way
//! into it, that crate as published, `ml-dsa` and AWS-LC. They have to agree
//! on every signature, good or bad, on every processor: a committee whose
//! members judge one differently forks.
//!
//! Each case says what the verdict is, so that a run with AVX2, one without
//! and one on ARM that all pass gave the same verdicts.
//! `LATTICE_ROUNDS` sets how many keys the made-up cases take.

#[cfg(test)]
mod forge;

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "places in signatures, which are kilobytes long"
)]
mod tests {
    use std::ops::Range;

    use aws_lc_rs::signature::{ML_DSA_65, ML_DSA_87, VerificationAlgorithm as _};
    use oleaph_crypto::{Algorithm, Signature, VerifyingKey};
    use wycheproof::{TestResult, mldsa_verify};

    use super::forge::{Draws, Set, forge, short};

    /// The rounds a run takes unless it is told.
    const ROUNDS: u64 = 100;

    /// A signature to judge.
    #[derive(Debug, Clone)]
    struct Case {
        key: Vec<u8>,
        context: Vec<u8>,
        message: Vec<u8>,
        signature: Vec<u8>,
    }

    impl Case {
        fn new(key: Vec<u8>, context: &[u8], message: &[u8], signature: Vec<u8>) -> Self {
            Self {
                key,
                context: context.to_vec(),
                message: message.to_vec(),
                signature,
            }
        }
    }

    /// What each judge says of a case: whether its signature checks out.
    type Verdicts = Vec<(&'static str, bool)>;

    /// Makes the key of a seed, and its signature over a message under a
    /// context: the context comes first.
    type Sign = fn([u8; 32], &[u8], &[u8]) -> (Vec<u8>, Vec<u8>);

    /// One part of a case, to change it.
    type Part = fn(&mut Case) -> &mut Vec<u8>;

    /// What the judges have to say.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Expected {
        Good,
        Bad,
    }

    /// A parameter set and those who judge its signatures.
    struct Bench {
        algorithm: Algorithm,
        set: Set,
        vectors: mldsa_verify::TestName,
        /// Judges a case whose key and signature have the right lengths.
        judge: fn(&Case) -> Verdicts,
        sign: Sign,
    }

    macro_rules! bench {
        ($set:expr, $vectors:ident, $algorithm:ident, $params:ty, $module:ident, $theirs:ident) => {
            Bench {
                algorithm: Algorithm::$algorithm,
                set: $set,
                vectors: mldsa_verify::TestName::$vectors,
                judge: |case| {
                    use libcrux_ml_dsa::$module as ours;
                    use libcrux_ml_dsa_published::$module as published;
                    let (context, message) = (&case.context[..], &case.message[..]);
                    let key = case.key[..].try_into().unwrap();
                    let signature = case.signature[..].try_into().unwrap();
                    let mut verdicts = Vec::new();
                    {
                        let key = libcrux_ml_dsa_published::MLDSAVerificationKey::new(key);
                        let signature = libcrux_ml_dsa_published::MLDSASignature::new(signature);
                        let verdict = published::verify(&key, message, context, &signature);
                        verdicts.push(("published", verdict.is_ok()));
                        let verdict =
                            published::portable::verify(&key, message, context, &signature);
                        verdicts.push(("published, portable", verdict.is_ok()));
                    }
                    {
                        let key = libcrux_ml_dsa::MLDSAVerificationKey::new(key);
                        let signature = libcrux_ml_dsa::MLDSASignature::new(signature);
                        let verdict = ours::verify(&key, message, context, &signature);
                        verdicts.push(("vendored", verdict.is_ok()));
                        let expanded = ours::ExpandedVerificationKey::new(&key);
                        let portable = ours::portable::ExpandedVerificationKey::new(&key);
                        // Twice, since a check must leave the key as it was.
                        for _ in 0..2 {
                            let verdict = expanded.verify(message, context, &signature);
                            verdicts.push(("vendored, expanded", verdict.is_ok()));
                            let verdict = portable.verify(message, context, &signature);
                            verdicts.push(("vendored, expanded, portable", verdict.is_ok()));
                        }
                    }
                    let key = ml_dsa::VerifyingKey::<$params>::decode(&key.into());
                    let verdict = ml_dsa::Signature::<$params>::try_from(&signature[..])
                        .is_ok_and(|decoded| key.verify_with_context(message, context, &decoded));
                    verdicts.push(("ml-dsa", verdict));
                    // The others take no context.
                    if context.is_empty() {
                        let verdict = $theirs.verify_sig(&case.key, message, &signature);
                        verdicts.push(("AWS-LC", verdict.is_ok()));
                        let key = VerifyingKey::from_parts(Algorithm::$algorithm, &case.key);
                        let signature = Signature::from_parts(Algorithm::$algorithm, &signature);
                        let verdict = key.unwrap().verify(message, &signature.unwrap());
                        verdicts.push(("this crate", verdict));
                    }
                    verdicts
                },
                sign: |seed, context, message| {
                    let pair = libcrux_ml_dsa_published::$module::generate_key_pair(seed);
                    let secret = &pair.signing_key;
                    let signature =
                        libcrux_ml_dsa_published::$module::sign(secret, message, context, seed);
                    (
                        pair.verification_key.as_ref().to_vec(),
                        signature.ok().unwrap().as_ref().to_vec(),
                    )
                },
            }
        };
    }

    /// The parameter sets this crate knows.
    fn benches() -> [Bench; 2] {
        [
            bench!(
                Set::SIXTY_FIVE,
                MlDsa65Verify,
                MlDsa65,
                ml_dsa::MlDsa65,
                ml_dsa_65,
                ML_DSA_65
            ),
            bench!(
                Set::EIGHTY_SEVEN,
                MlDsa87Verify,
                MlDsa87,
                ml_dsa::MlDsa87,
                ml_dsa_87,
                ML_DSA_87
            ),
        ]
    }

    impl Bench {
        /// Checks that all judge `case` as `expected`.
        fn all_say(&self, expected: Expected, case: &Case, what: &str) {
            let verdicts = (self.judge)(case);
            let good = expected == Expected::Good;
            assert!(
                verdicts.iter().all(|&(_, verdict)| verdict == good),
                "{} {what}: {expected:?} expected, {verdicts:?} for {case:?}",
                self.algorithm
            );
        }

        /// Checks that all judge `test`, of `key`, as it says, or that it
        /// says a key or a signature of another length is bad. Returns
        /// whether they judged it.
        fn agrees(&self, key: &[u8], test: &mldsa_verify::Test) -> bool {
            let expected = if test.result == TestResult::Valid {
                Expected::Good
            } else {
                Expected::Bad
            };
            let what = format!("{}: {}", test.tc_id, test.comment);
            let right = key.len() == self.algorithm.public_len()
                && test.sig.len() == self.algorithm.signature_len();
            if right {
                let context = test.ctx.as_ref().map(|context| context.to_vec());
                let context = context.unwrap_or_default();
                let case = Case::new(key.to_vec(), &context, &test.msg, test.sig.to_vec());
                self.all_say(expected, &case, &what);
            } else {
                assert_eq!(expected, Expected::Bad, "{what}");
            }
            right
        }

        /// Checks that all refuse `good` with each of its parts damaged.
        fn all_refuse_damaged(&self, good: &Case, draws: &mut Draws) {
            let hint_at = self.set.hint_at();
            let (key, signature) = (good.key.len(), good.signature.len());
            let parts: [(&str, Part, Range<usize>); 5] = [
                ("c̃", |case| &mut case.signature, 0..self.set.response_at()),
                (
                    "z",
                    |case| &mut case.signature,
                    self.set.response_at()..hint_at,
                ),
                ("hint", |case| &mut case.signature, hint_at..signature),
                ("ρ", |case| &mut case.key, 0..32),
                ("t1", |case| &mut case.key, 32..key),
            ];
            for (name, part, range) in parts {
                let mut damaged = good.clone();
                flip(&mut part(&mut damaged)[range], draws);
                self.all_say(Expected::Bad, &damaged, name);
            }
            let longer: [(&str, Part); 2] = [
                ("a longer message", |case| &mut case.message),
                ("a longer context", |case| &mut case.context),
            ];
            for (name, part) in longer {
                let mut damaged = good.clone();
                part(&mut damaged).push(0);
                self.all_say(Expected::Bad, &damaged, name);
            }
        }

        /// Checks that all refuse `case` with its hint written another way,
        /// which means the same but for `HintBitUnpack`'s checks.
        fn all_refuse_rewritten(&self, case: &Case) {
            let (hint_at, ones) = (self.set.hint_at(), self.set.ones());
            let hint = case.signature[hint_at..].to_vec();
            // How many ones there are in the first row, and in all.
            let first = usize::from(hint[ones]);
            let count = usize::from(hint[hint.len() - 1]);
            let most = u8::try_from(ones).unwrap();
            // The bytes of the hint to change, and to what.
            let mut changes = vec![
                ("too many ones", hint.len() - 1, most + 1),
                ("255 ones", hint.len() - 1, 255),
            ];
            if first > 0 {
                changes.push(("fewer after more", ones + 1, hint[ones] - 1));
            }
            if first > 1 {
                changes.push(("one twice", 1, hint[0]));
            }
            if count < ones {
                changes.push(("a place past the last", count, 1));
                changes.push(("the very last place", ones - 1, 255));
            }
            for (name, at, value) in changes {
                let mut other = case.clone();
                other.signature[hint_at + at] = value;
                self.all_say(Expected::Bad, &other, name);
            }
            if first > 1 {
                let mut other = case.clone();
                other.signature.swap(hint_at, hint_at + 1);
                self.all_say(Expected::Bad, &other, "the first two swapped");
            }
        }

        /// A case no key signed, whose `z` is `response`.
        fn forged(&self, response: &[[i64; 256]], round: u64, draws: &mut Draws) -> Case {
            let (context, message) = message(round, draws);
            let length = u8::try_from(context.len()).unwrap();
            let framed = [&[0, length], &context[..], &message[..]].concat();
            let (key, signature) = forge(self.set, &framed, response, draws);
            Case::new(key, &context, &message, signature)
        }
    }

    /// Flips one bit of `bytes`.
    fn flip(bytes: &mut [u8], draws: &mut Draws) {
        let at = draws.below(bytes.len());
        bytes[at] ^= 1 << draws.below(8);
    }

    /// The rounds to take.
    fn rounds() -> Range<u64> {
        let told = std::env::var("LATTICE_ROUNDS");
        0..told.map_or(ROUNDS, |rounds| rounds.parse().unwrap())
    }

    /// A message of up to 199 bytes and a context, empty every other time.
    fn message(round: u64, draws: &mut Draws) -> (Vec<u8>, Vec<u8>) {
        let context = if round.is_multiple_of(2) {
            Vec::new()
        } else {
            draws.bytes::<255>()[..draws.below(256)].to_vec()
        };
        (context, draws.bytes::<199>()[..draws.below(200)].to_vec())
    }

    #[test]
    fn all_judge_as_wycheproof_does() {
        for bench in benches() {
            let set = mldsa_verify::TestSet::load(bench.vectors).unwrap();
            let judged = set
                .test_groups
                .iter()
                .flat_map(|group| group.tests.iter().map(|test| (&group.pubkey, test)))
                .filter(|(key, test)| bench.agrees(key, test))
                .count();
            assert!(judged > 50, "{judged} judged");
        }
    }

    #[test]
    fn all_take_what_a_key_signed_and_nothing_near_it() {
        for bench in benches() {
            for round in rounds() {
                let mut draws = Draws::new("signed", round);
                let (context, message) = message(round, &mut draws);
                let (key, signature) = (bench.sign)(draws.bytes(), &context, &message);
                let case = Case::new(key, &context, &message, signature);
                bench.all_say(Expected::Good, &case, "signed");
                bench.all_refuse_damaged(&case, &mut draws);
                bench.all_refuse_rewritten(&case);
            }
        }
    }

    #[test]
    fn all_take_forgeries_at_the_bounds_and_none_past_them() {
        for bench in benches() {
            for round in rounds() {
                let mut draws = Draws::new("forged", round);
                let mut response = short(bench.set, &mut draws);
                let case = bench.forged(&response, round, &mut draws);
                bench.all_say(Expected::Good, &case, "forged");
                bench.all_refuse_rewritten(&case);
                // One too long, at either end, by one or by the most that
                // its encoding holds, in any place.
                let past = bench.set.longest() + 1;
                let far = 1 << 19;
                let ends = [past, -past, far, 1 - far];
                response[draws.below(bench.set.columns())][draws.below(256)] = ends[draws.below(4)];
                let long = bench.forged(&response, round, &mut draws);
                bench.all_say(Expected::Bad, &long, "too long");
            }
        }
    }
}
