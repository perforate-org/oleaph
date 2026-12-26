//! What contracts are asked and answer, as Ethereum's ABI writes it: words of
//! 32 bytes, those of a fixed length in place and others behind a word that
//! says where they start.

/// How many bytes a word has.
const WORD: usize = 32;

/// A word.
pub(crate) type Word = [u8; WORD];

/// A value that a contract is asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    /// One of a fixed length: a number, an address or a hash.
    Word(Word),
    /// Bytes, or a text's.
    Bytes(Vec<u8>),
    /// As many as there are, of one type.
    List(Vec<Self>),
    /// A structure of which a part is of no fixed length.
    Tuple(Vec<Self>),
}

impl Value {
    /// A number.
    pub(crate) fn number(number: impl Into<u128>) -> Self {
        Self::Word(word(number))
    }

    /// `values`, each as `each` has it.
    pub(crate) fn list<T>(values: &[T], each: impl Fn(&T) -> Self) -> Self {
        Self::List(values.iter().map(each).collect())
    }

    /// A text.
    pub(crate) fn text(text: &str) -> Self {
        Self::Bytes(text.as_bytes().to_vec())
    }

    /// What is written of it behind the word that says where, unless it is a
    /// word.
    fn behind(&self) -> Option<Vec<u8>> {
        match self {
            Self::Word(_) => None,
            Self::Bytes(bytes) => {
                let rest = bytes.len().next_multiple_of(WORD);
                let mut behind = word(count(bytes)).to_vec();
                behind.extend(bytes.iter().chain(std::iter::repeat(&0)).take(rest));
                Some(behind)
            }
            Self::List(values) => Some([&word(count(values))[..], &encode(values)].concat()),
            Self::Tuple(values) => Some(encode(values)),
        }
    }
}

/// `values` one after the other, as the arguments of a call or the fields of a
/// structure.
pub(crate) fn encode(values: &[Value]) -> Vec<u8> {
    let heads = values.len().saturating_mul(WORD);
    let (mut head, mut behind) = (Vec::new(), Vec::new());
    for value in values {
        match (value, value.behind()) {
            (Value::Word(word), _) => head.extend(word),
            (_, bytes) => {
                let start = heads.saturating_add(behind.len());
                head.extend(word(u64::try_from(start).unwrap_or(u64::MAX)));
                behind.extend(bytes.unwrap_or_default());
            }
        }
    }
    head.append(&mut behind);
    head
}

/// `number` as a word.
pub(crate) fn word(number: impl Into<u128>) -> Word {
    let mut word = [0; WORD];
    if let Some(low) = word.last_chunk_mut::<16>() {
        *low = number.into().to_be_bytes();
    }
    word
}

fn count<T>(values: &[T]) -> u64 {
    u64::try_from(values.len()).unwrap_or(u64::MAX)
}

/// What a contract answered, or a structure or list in it. Each part is asked
/// for by its place, and is `None` where the answer is not as it should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Answer<'a>(&'a [u8]);

impl<'a> Answer<'a> {
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    /// The word at `at`.
    pub(crate) fn word(self, at: usize) -> Option<Word> {
        let rest = self.0.get(at.checked_mul(WORD)?..)?;
        rest.first_chunk().copied()
    }

    /// The number at `at`: the most there is where it is more.
    pub(crate) fn number(self, at: usize) -> Option<u128> {
        let word = self.word(at)?;
        let (high, low) = word.split_first_chunk::<16>()?;
        let low = u128::from_be_bytes(low.try_into().ok()?);
        Some(if *high == [0; 16] { low } else { u128::MAX })
    }

    /// The number at `at`, if it is no more than ids, epochs and lengths are.
    pub(crate) fn id(self, at: usize) -> Option<u64> {
        u64::try_from(self.number(at)?).ok()
    }

    /// The structure that the word at `at` says the start of.
    pub(crate) fn tuple(self, at: usize) -> Option<Self> {
        let start = usize::try_from(self.id(at)?).ok()?;
        self.0.get(start..).map(Self)
    }

    /// The bytes at `at`.
    pub(crate) fn bytes(self, at: usize) -> Option<&'a [u8]> {
        let there = self.tuple(at)?;
        let len = usize::try_from(there.id(0)?).ok()?;
        there.0.get(WORD..)?.get(..len)
    }

    /// The list at `at`, each of which `each` reads from it by its place.
    pub(crate) fn list<T>(
        self,
        at: usize,
        each: impl Fn(Self, usize) -> Option<T>,
    ) -> Option<Vec<T>> {
        let there = self.tuple(at)?;
        let len = usize::try_from(there.id(0)?).ok()?;
        let values = Self(there.0.get(WORD..)?);
        // Whoever answers says any length: it ends where the answer does.
        (0..len).map(|place| each(values, place)).collect()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Answer, Value, encode, word};

    /// The bytes that `lines` of hex are.
    fn hex(lines: &[&str]) -> Vec<u8> {
        let digits = lines.concat();
        let pairs = digits.as_bytes().chunks(2);
        let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
        pairs.map(byte).collect()
    }

    /// The example of the specification: `f(uint256,uint32[],bytes10,bytes)`
    /// with `(0x123, [0x456, 0x789], "1234567890", "Hello, world!")`.
    #[test]
    fn values_are_written_as_the_specification_has_them() {
        let mut fixed = [0; 32];
        fixed[..10].copy_from_slice(b"1234567890");
        let values = [
            Value::number(0x123_u32),
            Value::list(&[0x456_u32, 0x789], |number| Value::number(*number)),
            Value::Word(fixed),
            Value::text("Hello, world!"),
        ];
        let written = hex(&[
            "0000000000000000000000000000000000000000000000000000000000000123",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "3132333435363738393000000000000000000000000000000000000000000000",
            "00000000000000000000000000000000000000000000000000000000000000e0",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000456",
            "0000000000000000000000000000000000000000000000000000000000000789",
            "000000000000000000000000000000000000000000000000000000000000000d",
            "48656c6c6f2c20776f726c642100000000000000000000000000000000000000",
        ]);
        assert_eq!(encode(&values), written);
        let answer = Answer::new(&written);
        assert_eq!(answer.id(0), Some(0x123));
        assert_eq!(answer.list(1, Answer::id), Some(vec![0x456, 0x789]));
        assert_eq!(answer.word(2), Some(fixed));
        assert_eq!(answer.bytes(3), Some(&b"Hello, world!"[..]));
        assert_eq!(answer.word(9), None);
    }

    #[test]
    fn structures_in_lists_are_read_from_where_they_start() {
        let pieces = Value::list(&["one", "another"], |name| {
            Value::Tuple(vec![Value::number(7_u8), Value::text(name)])
        });
        let bytes = encode(&[Value::number(1_u8), pieces, Value::text("")]);
        let answer = Answer::new(&bytes);
        let read = answer.list(1, |list, at| {
            let piece = list.tuple(at)?;
            Some((piece.id(0)?, piece.bytes(1)?))
        });
        assert_eq!(read, Some(vec![(7, &b"one"[..]), (7, &b"another"[..])]));
        assert_eq!(answer.bytes(2), Some(&[][..]));
    }

    #[test]
    fn a_number_that_is_too_large_is_the_most_there_is() {
        let mut large = word(5_u8);
        let small = Answer::new(&large).number(0);
        assert_eq!(small, Some(5));
        large[15] = 1;
        assert_eq!(Answer::new(&large).number(0), Some(u128::MAX));
        assert_eq!(Answer::new(&large).id(0), None);
        let most = word(u128::MAX);
        assert_eq!(Answer::new(&most).number(0), Some(u128::MAX));
    }

    proptest! {
        #[test]
        fn reading_an_answer_never_panics(bytes in proptest::collection::vec(0_u8..3, 0..200)) {
            let answer = Answer::new(&bytes);
            for at in [0, 1, usize::MAX] {
                let _bytes = answer.bytes(at);
                let _list = answer.list(at, |list, at| list.tuple(at)?.bytes(0));
            }
        }
    }
}
