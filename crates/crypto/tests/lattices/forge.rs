//! FIPS 204's `ML-DSA.Verify_internal` read off the standard, as far as it
//! takes to make signatures without a secret key: for a public key whose
//! `t1` is zero, `w'` is `A z`, whatever the challenge. So any short enough
//! `z` and any hint make a signature that checks out, and the tests put them
//! where an implementation is likeliest to be wrong: at the bound of `z`,
//! and hints on the coefficients next to where their high bits change.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    reason = "the standard's arithmetic, on numbers far below where it overflows"
)]

use shake::digest::{ExtendableOutput as _, Update as _, XofReader as _};
use shake::{Shake128, Shake256};

/// The modulus.
const Q: i64 = 8_380_417;

/// A 512th root of unity modulo [`Q`].
const ROOT: i64 = 1753;

/// Coefficients of a polynomial.
const N: usize = 256;

/// `γ1`, of both sets: `z` is encoded in 20 bits a coefficient.
const GAMMA1: i64 = 1 << 19;

/// `γ2`, of both sets.
const GAMMA2: i64 = (Q - 1) / 32;

/// The values high bits take: `(Q - 1) / 2γ2`.
const HIGHS: i64 = 16;

type Polynomial = [i64; N];

/// What the two parameter sets differ in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Set {
    /// Rows of `A`: `k`.
    rows: usize,
    /// Columns of `A`: `ℓ`.
    columns: usize,
    /// `β`: `z` stays below `γ1 - β`.
    beta: i64,
    /// `ω`: the most ones a hint has.
    ones: usize,
    /// The bytes of `c̃`.
    challenge: usize,
}

impl Set {
    /// ML-DSA-65.
    pub(crate) const SIXTY_FIVE: Self = Self {
        rows: 6,
        columns: 5,
        beta: 196,
        ones: 55,
        challenge: 48,
    };

    /// ML-DSA-87.
    pub(crate) const EIGHTY_SEVEN: Self = Self {
        rows: 8,
        columns: 7,
        beta: 120,
        ones: 75,
        challenge: 64,
    };

    /// How many polynomials `z` has.
    pub(crate) const fn columns(self) -> usize {
        self.columns
    }

    /// The most ones a hint has.
    pub(crate) const fn ones(self) -> usize {
        self.ones
    }

    /// Where `z` starts in a signature.
    pub(crate) const fn response_at(self) -> usize {
        self.challenge
    }

    /// Where the hint starts in a signature: its ones' places, then how many
    /// there are up to each row.
    pub(crate) const fn hint_at(self) -> usize {
        self.challenge + self.columns * N * 20 / 8
    }

    /// The largest absolute value of a coefficient of `z`.
    pub(crate) const fn longest(self) -> i64 {
        GAMMA1 - self.beta - 1
    }
}

/// Bytes that look random and are the same on every run.
pub(crate) struct Draws(shake::Shake256Reader);

impl std::fmt::Debug for Draws {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Draws").finish_non_exhaustive()
    }
}

impl Draws {
    /// The draws named `name` and `round`.
    pub(crate) fn new(name: &str, round: u64) -> Self {
        let mut hash = Shake256::default();
        hash.update(name.as_bytes());
        hash.update(&round.to_le_bytes());
        Self(hash.finalize_xof())
    }

    /// The next `M` bytes.
    pub(crate) fn bytes<const M: usize>(&mut self) -> [u8; M] {
        let mut bytes = [0; M];
        self.0.read(&mut bytes);
        bytes
    }

    /// A number below `end`, which is not zero.
    pub(crate) fn below(&mut self, end: usize) -> usize {
        let drawn = u64::from_le_bytes(self.bytes());
        usize::try_from(drawn % u64::try_from(end).unwrap()).unwrap()
    }
}

/// `SHAKE256` of `parts` one after another, as `length` bytes: `H`.
fn hash(parts: &[&[u8]], length: usize) -> Vec<u8> {
    let mut hash = Shake256::default();
    for part in parts {
        hash.update(part);
    }
    let mut bytes = vec![0; length];
    hash.finalize_xof().read(&mut bytes);
    bytes
}

/// The powers of [`ROOT`] in the order the transform takes them.
fn roots() -> Polynomial {
    std::array::from_fn(|at| {
        let turned = u8::try_from(at).unwrap().reverse_bits();
        (0..turned).fold(1, |power, _| power * ROOT % Q)
    })
}

/// `NTT`: Algorithm 41.
fn transform(polynomial: &mut Polynomial, roots: &Polynomial) {
    let mut at = 0;
    for length in [128, 64, 32, 16, 8, 4, 2, 1] {
        for start in (0..N).step_by(2 * length) {
            at += 1;
            for low in start..start + length {
                let turned = roots[at] * polynomial[low + length] % Q;
                polynomial[low + length] = (polynomial[low] - turned).rem_euclid(Q);
                polynomial[low] = (polynomial[low] + turned) % Q;
            }
        }
    }
}

/// `NTT⁻¹`: Algorithm 42.
fn restore(polynomial: &mut Polynomial, roots: &Polynomial) {
    let mut at = N;
    for length in [1, 2, 4, 8, 16, 32, 64, 128] {
        for start in (0..N).step_by(2 * length) {
            at -= 1;
            for low in start..start + length {
                let (first, second) = (polynomial[low], polynomial[low + length]);
                polynomial[low] = (first + second) % Q;
                polynomial[low + length] = roots[at] * (second - first).rem_euclid(Q) % Q;
            }
        }
    }
    // The inverse of 256.
    for coefficient in polynomial {
        *coefficient = *coefficient * 8_347_681 % Q;
    }
}

/// `RejNTTPoly`: the polynomial of `A` in `row` and `column`.
fn entry(seed: &[u8; 32], row: usize, column: usize) -> Polynomial {
    let mut hash = Shake128::default();
    hash.update(seed);
    hash.update(&[u8::try_from(column).unwrap(), u8::try_from(row).unwrap()]);
    let mut reader = hash.finalize_xof();
    std::array::from_fn(|_| {
        loop {
            let mut bytes = [0; 3];
            reader.read(&mut bytes);
            let drawn =
                i64::from(bytes[0]) | i64::from(bytes[1]) << 8 | i64::from(bytes[2] & 0x7f) << 16;
            if drawn < Q {
                break drawn;
            }
        }
    })
}

/// `A z`, for the `A` of `seed`.
fn product(set: Set, seed: &[u8; 32], response: &[Polynomial]) -> Vec<Polynomial> {
    let roots = roots();
    let mut turned = response.to_vec();
    for polynomial in &mut turned {
        for coefficient in polynomial.iter_mut() {
            *coefficient = coefficient.rem_euclid(Q);
        }
        transform(polynomial, &roots);
    }
    (0..set.rows)
        .map(|row| {
            let mut sum = [0; N];
            for (column, polynomial) in turned.iter().enumerate() {
                let entry = entry(seed, row, column);
                for at in 0..N {
                    sum[at] = (sum[at] + entry[at] * polynomial[at]) % Q;
                }
            }
            restore(&mut sum, &roots);
            sum
        })
        .collect()
}

/// `Decompose`: the high bits and the rest, which is centred.
fn decompose(coefficient: i64) -> (i64, i64) {
    let rest = coefficient % (2 * GAMMA2);
    let low = if rest > GAMMA2 {
        rest - 2 * GAMMA2
    } else {
        rest
    };
    if coefficient - low == Q - 1 {
        (0, low - 1)
    } else {
        ((coefficient - low) / (2 * GAMMA2), low)
    }
}

/// `UseHint` where the hint is one.
fn hinted(coefficient: i64) -> i64 {
    match decompose(coefficient) {
        (high, low) if low > 0 => (high + 1) % HIGHS,
        (high, _) => (high - 1).rem_euclid(HIGHS),
    }
}

/// How far `coefficient` is from where [`hinted`] or its high bits change.
fn margin(coefficient: i64) -> i64 {
    let (_, low) = decompose(coefficient);
    low.abs().min(GAMMA2 - low.abs())
}

/// Packs `values` of `width` bits each, the lowest bits first.
fn pack(values: impl IntoIterator<Item = i64>, width: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let (mut held, mut bits) = (0_i64, 0);
    for value in values {
        held |= value << bits;
        bits += width;
        while bits >= 8 {
            bytes.push(u8::try_from(held & 0xff).unwrap());
            held >>= 8;
            bits -= 8;
        }
    }
    bytes
}

/// A `z` with coefficients up to [`Set::longest`], some just that long.
pub(crate) fn short(set: Set, draws: &mut Draws) -> Vec<Polynomial> {
    let longest = set.longest();
    let width = usize::try_from(2 * longest + 1).unwrap();
    let mut response: Vec<Polynomial> = (0..set.columns)
        .map(|_| std::array::from_fn(|_| i64::try_from(draws.below(width)).unwrap() - longest))
        .collect();
    for sign in [1, -1] {
        response[draws.below(set.columns)][draws.below(N)] = sign * longest;
    }
    response
}

/// A public key and its signature over `framed`, a message as `ML-DSA.Verify` frames it, with
/// the response `response`, which checks out if that is short enough. Half
/// of its hint's ones are on the coefficients of the least [`margin`], and
/// the others anywhere.
pub(crate) fn forge(
    set: Set,
    framed: &[u8],
    response: &[Polynomial],
    draws: &mut Draws,
) -> (Vec<u8>, Vec<u8>) {
    let seed = draws.bytes::<32>();
    let mut key = seed.to_vec();
    key.resize(32 + set.rows * N * 10 / 8, 0);

    let product = product(set, &seed, response);
    let mut places: Vec<(usize, usize)> = (0..set.rows)
        .flat_map(|row| (0..N).map(move |at| (row, at)))
        .collect();
    places.sort_by_key(|&(row, at)| margin(product[row][at]));
    for at in set.ones / 2..set.ones {
        let other = at + draws.below(places.len() - at);
        places.swap(at, other);
    }
    // A hint may have fewer ones than its most, or none.
    let fewer = [set.ones, set.ones, draws.below(set.ones + 1)][draws.below(3)];
    places.truncate(fewer);
    places.sort_unstable();

    let high = (0..set.rows).flat_map(|row| {
        let (product, places) = (&product, &places);
        (0..N).map(move |at| {
            let coefficient = product[row][at];
            if places.binary_search(&(row, at)).is_ok() {
                hinted(coefficient)
            } else {
                decompose(coefficient).0
            }
        })
    });
    let name = hash(&[&hash(&[&key], 64), framed], 64);
    let mut signature = hash(&[&name, &pack(high, 4)], set.challenge);
    let response = response.iter().flatten().map(|value| GAMMA1 - value);
    signature.extend(pack(response, 20));

    let mut hint: Vec<u8> = places
        .iter()
        .map(|&(_, at)| u8::try_from(at).unwrap())
        .collect();
    hint.resize(set.ones, 0);
    hint.extend((0..set.rows).map(|row| {
        let upto = places.iter().filter(|place| place.0 <= row).count();
        u8::try_from(upto).unwrap()
    }));
    signature.extend(hint);
    (key, signature)
}
