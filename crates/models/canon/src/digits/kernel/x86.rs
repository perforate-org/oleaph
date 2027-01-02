//! The sums with the vectors of x86-64 processors.
#![expect(
    unsafe_code,
    reason = "the vector instructions of a processor can only be called so, each once it was found"
)]

use std::arch::x86_64::{
    __m256i, __m512i, _mm_loadu_si128, _mm256_add_epi16, _mm256_add_epi32, _mm256_cvtepi8_epi16,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_setzero_si256, _mm256_slli_epi16,
    _mm256_storeu_si256, _mm512_add_epi16, _mm512_cvtepi8_epi16, _mm512_dpwssd_epi32,
    _mm512_loadu_si512, _mm512_setzero_si512, _mm512_slli_epi16, _mm512_storeu_si512,
};

use super::{Input, Row, plain, together};

/// The columns that are summed at once: a lane of 32 bits adds an eighth of
/// their products, each at most `2^21`.
const MOST: usize = 4096;

/// Vectors that this machine has: only [`all`](Self::all) makes one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Vectors(Kind);

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// Of 256 bits.
    Avx2,
    /// Of 512 bits, with an instruction that multiplies and adds.
    Avx512,
}

impl Vectors {
    /// Those that this machine has, the fastest first.
    pub(super) fn all() -> impl Iterator<Item = Self> {
        let wide = [
            is_x86_feature_detected!("avx512bw"),
            is_x86_feature_detected!("avx512vnni"),
        ];
        let wide = wide
            .into_iter()
            .all(|has| has)
            .then_some(Self(Kind::Avx512));
        let narrow = is_x86_feature_detected!("avx2").then_some(Self(Kind::Avx2));
        wide.into_iter().chain(narrow)
    }

    pub(super) fn sums(self, row: Row<'_>, inputs: &[Input<'_>], sums: &mut [i64]) {
        sums.fill(0);
        for (at, part) in row.parts(MOST).enumerate() {
            self.add(part, |input| input.part(MOST, at), inputs, sums);
        }
    }

    /// Adds the sums of `row`, of at most [`MOST`] columns, with that `part` of
    /// each of `inputs`.
    fn add<'a>(
        self,
        row: Row<'_>,
        part: impl Fn(Input<'a>) -> Input<'a>,
        inputs: &[Input<'a>],
        sums: &mut [i64],
    ) {
        // Four at once keep the processor's multipliers busier than one.
        let (fours, others) = match self.0 {
            Kind::Avx2 => (&[][..], inputs),
            Kind::Avx512 => inputs.as_chunks::<4>(),
        };
        let (four_sums, other_sums) = sums.split_at_mut(fours.len().saturating_mul(4));
        for (all, four) in four_sums.chunks_exact_mut(4).zip(fours) {
            // SAFETY: `all` found AVX-512 with BW, which has F, and VNNI.
            let more = unsafe { avx512(row, four.map(&part)) };
            for (sum, one) in all.iter_mut().zip(more) {
                *sum = sum.wrapping_add(one);
            }
        }
        for (sum, &input) in other_sums.iter_mut().zip(others) {
            let input = part(input);
            let [more] = match self.0 {
                // SAFETY: `all` found AVX2.
                Kind::Avx2 => [unsafe { avx2(row, input) }],
                // SAFETY: as above.
                Kind::Avx512 => unsafe { avx512(row, [input]) },
            };
            *sum = sum.wrapping_add(more);
        }
    }
}

/// The columns of `row` in vectors of `N`, and those after the last whole one.
fn columns<const N: usize>(Row(planes): Row<'_>) -> (impl Iterator<Item = [&[i8; N]; 3]>, Row<'_>) {
    let planes = planes.map(<[i8]>::as_chunks::<N>);
    let [first, second, third] = planes.map(|(vectors, _)| vectors.iter());
    let all = first.zip(second).zip(third);
    (
        all.map(|((a, b), c)| [a, b, c]),
        Row(planes.map(|(_, end)| end)),
    )
}

/// As [`columns`], of an input.
fn numbers<const N: usize>(
    Input(halves): Input<'_>,
) -> (impl Iterator<Item = [&[i16; N]; 2]>, Input<'_>) {
    let halves = halves.map(<[i16]>::as_chunks::<N>);
    let [high, low] = halves.map(|(vectors, _)| vectors.iter());
    (
        high.zip(low).map(<[_; 2]>::from),
        Input(halves.map(|(_, end)| end)),
    )
}

#[target_feature(enable = "avx2")]
fn avx2(row: Row<'_>, input: Input<'_>) -> i64 {
    let (weights, end) = columns::<16>(row);
    let (numbers, input_end) = numbers::<16>(input);
    let mut sums = [_mm256_setzero_si256(); 4];
    for (bytes, pair) in weights.zip(numbers) {
        let digits = bytes.map(|bytes| {
            // SAFETY: it reads as many bytes as the array has.
            _mm256_cvtepi8_epi16(unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) })
        });
        let pair = pair.map(|half| -> __m256i {
            // SAFETY: as above.
            unsafe { _mm256_loadu_si256(half.as_ptr().cast()) }
        });
        let [first, second, third] = digits;
        let [high, low] = pair;
        let both = _mm256_add_epi16(_mm256_slli_epi16::<8>(first), second);
        for (sum, (digit, number)) in
            sums.iter_mut()
                .zip([(first, high), (second, high), (third, high), (both, low)])
        {
            *sum = _mm256_add_epi32(*sum, _mm256_madd_epi16(digit, number));
        }
    }
    let sums = sums.map(|sum| {
        let mut lanes = [0_i32; 8];
        // SAFETY: the lanes are 256 bits.
        unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), sum) };
        lanes.iter().map(|&lane| i64::from(lane)).sum()
    });
    together(sums).wrapping_add(plain(end, input_end))
}

#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
fn avx512<const L: usize>(row: Row<'_>, inputs: [Input<'_>; L]) -> [i64; L] {
    let (weights, end) = columns::<32>(row);
    let mut inputs = inputs.map(|input| (numbers::<32>(input), [_mm512_setzero_si512(); 4]));
    for bytes in weights {
        let [first, second, third] = bytes.map(|bytes| {
            // SAFETY: it reads as many bytes as the array has.
            _mm512_cvtepi8_epi16(unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) })
        });
        let both = _mm512_add_epi16(_mm512_slli_epi16::<8>(first), second);
        for ((numbers, _), sums) in &mut inputs {
            add512(sums, [first, second, third, both], numbers.next());
        }
    }
    inputs.map(|((_, input_end), sums)| {
        let sums = sums.map(|sum| {
            let mut lanes = [0_i32; 16];
            // SAFETY: the lanes are 512 bits.
            unsafe { _mm512_storeu_si512(lanes.as_mut_ptr().cast(), sum) };
            lanes.iter().map(|&lane| i64::from(lane)).sum()
        });
        together(sums).wrapping_add(plain(end, input_end))
    })
}

/// Adds to each of `sums` the products of its one of `digits` with the high or,
/// for the last, the low parts of `pair`.
#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
#[inline]
fn add512(sums: &mut [__m512i; 4], digits: [__m512i; 4], pair: Option<[&[i16; 32]; 2]>) {
    let Some(pair) = pair else { return };
    let [high, low] = pair.map(|half| -> __m512i {
        // SAFETY: it reads as many bytes as the array has.
        unsafe { _mm512_loadu_si512(half.as_ptr().cast()) }
    });
    for ((sum, digit), number) in sums.iter_mut().zip(digits).zip([high, high, high, low]) {
        *sum = _mm512_dpwssd_epi32(*sum, digit, number);
    }
}
