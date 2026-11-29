//! The part of CBOR (RFC 8949) that the Internet Computer's certificates
//! and signatures use: unsigned integers, byte and text strings, arrays,
//! maps and tags, all of definite length.

/// How deeply items may nest. Certificates nest a few dozen levels at
/// most; the bound keeps a hostile input from exhausting the stack.
const MAX_DEPTH: usize = 128;

/// CBOR's tag for "self-described CBOR", which the Internet Computer puts
/// before certificates and signatures.
const SELF_DESCRIBED: u64 = 55_799;

/// One decoded item, borrowing its strings from the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item<'a> {
    /// Major type 0.
    Unsigned(u64),
    /// Major type 2.
    Bytes(&'a [u8]),
    /// Major type 3.
    Text(&'a str),
    /// Major type 4.
    Array(Vec<Self>),
    /// Major type 5, in the input's order.
    Map(Vec<(Self, Self)>),
    /// Major type 6.
    Tag(u64, Box<Self>),
}

/// The input is not CBOR of the kind this module reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("malformed CBOR")]
pub(crate) struct Malformed;

impl<'a> Item<'a> {
    /// Decodes `bytes`, which must hold exactly one item.
    pub(crate) fn decode(bytes: &'a [u8]) -> Result<Self, Malformed> {
        let mut reader = Reader { rest: bytes };
        let item = reader.item(MAX_DEPTH)?;
        if reader.rest.is_empty() {
            Ok(item)
        } else {
            Err(Malformed)
        }
    }

    /// The item inside a "self-described CBOR" tag, or the item itself
    /// when there is no such tag.
    pub(crate) fn described(self) -> Self {
        match self {
            Self::Tag(SELF_DESCRIBED, inner) => *inner,
            Self::Tag(..)
            | Self::Unsigned(_)
            | Self::Bytes(_)
            | Self::Text(_)
            | Self::Array(_)
            | Self::Map(_) => self,
        }
    }

    /// Whether it is wrapped in a "self-described CBOR" tag.
    pub(crate) const fn is_described(&self) -> Described {
        match self {
            Self::Tag(SELF_DESCRIBED, _) => Described::Yes,
            Self::Tag(..)
            | Self::Unsigned(_)
            | Self::Bytes(_)
            | Self::Text(_)
            | Self::Array(_)
            | Self::Map(_) => Described::No,
        }
    }

    /// The fields of a map keyed by text.
    pub(crate) fn into_fields(self) -> Result<Fields<'a>, Malformed> {
        let Self::Map(entries) = self else {
            return Err(Malformed);
        };
        entries
            .into_iter()
            .map(|(key, value)| match key {
                Self::Text(name) => Ok((name, value)),
                Self::Unsigned(_)
                | Self::Bytes(_)
                | Self::Array(_)
                | Self::Map(_)
                | Self::Tag(..) => Err(Malformed),
            })
            .collect::<Result<_, _>>()
            .map(|entries| Fields { entries })
    }

    /// Its bytes, if it is a byte string.
    pub(crate) const fn bytes(&self) -> Result<&'a [u8], Malformed> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            Self::Unsigned(_) | Self::Text(_) | Self::Array(_) | Self::Map(_) | Self::Tag(..) => {
                Err(Malformed)
            }
        }
    }

    /// Its items, if it is an array.
    pub(crate) fn into_items(self) -> Result<Vec<Self>, Malformed> {
        match self {
            Self::Array(items) => Ok(items),
            Self::Unsigned(_) | Self::Bytes(_) | Self::Text(_) | Self::Map(_) | Self::Tag(..) => {
                Err(Malformed)
            }
        }
    }
}

/// Whether an item carried the "self-described CBOR" tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Described {
    /// It did.
    Yes,
    /// It did not.
    No,
}

/// A map's fields, by name.
#[derive(Debug)]
pub(crate) struct Fields<'a> {
    entries: Vec<(&'a str, Item<'a>)>,
}

impl<'a> Fields<'a> {
    /// Takes the field `name` out, if it is there.
    pub(crate) fn take(&mut self, name: &str) -> Option<Item<'a>> {
        let at = self.entries.iter().position(|(key, _)| *key == name)?;
        Some(self.entries.swap_remove(at).1)
    }

    /// Takes the field `name` out, which must be there.
    pub(crate) fn require(&mut self, name: &str) -> Result<Item<'a>, Malformed> {
        self.take(name).ok_or(Malformed)
    }
}

/// Reads items from the front of its input.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Malformed> {
        let (taken, rest) = self.rest.split_at_checked(len).ok_or(Malformed)?;
        self.rest = rest;
        Ok(taken)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.take(N)?.try_into().map_err(|_| Malformed)
    }

    /// The argument that follows an initial byte with `info` in its low
    /// five bits. Indefinite lengths (31) and the reserved values are
    /// refused.
    fn argument(&mut self, info: u8) -> Result<u64, Malformed> {
        match info {
            0..=23 => Ok(u64::from(info)),
            24 => self
                .fixed::<1>()
                .map(|bytes| u64::from(u8::from_be_bytes(bytes))),
            25 => self
                .fixed::<2>()
                .map(|bytes| u64::from(u16::from_be_bytes(bytes))),
            26 => self
                .fixed::<4>()
                .map(|bytes| u64::from(u32::from_be_bytes(bytes))),
            27 => self.fixed::<8>().map(u64::from_be_bytes),
            _ => Err(Malformed),
        }
    }

    fn item(&mut self, depth: usize) -> Result<Item<'a>, Malformed> {
        let depth = depth.checked_sub(1).ok_or(Malformed)?;
        let [initial] = self.fixed::<1>()?;
        let argument = self.argument(initial & 0x1f)?;
        let len = || usize::try_from(argument).map_err(|_| Malformed);
        match initial >> 5 {
            0 => Ok(Item::Unsigned(argument)),
            2 => self.take(len()?).map(Item::Bytes),
            3 => str::from_utf8(self.take(len()?)?)
                .map(Item::Text)
                .map_err(|_| Malformed),
            // Each item takes at least a byte, so a count beyond the input
            // fails when the input runs out, before it allocates much.
            4 => (0..argument)
                .map(|_| self.item(depth))
                .collect::<Result<_, _>>()
                .map(Item::Array),
            5 => (0..argument)
                .map(|_| Ok((self.item(depth)?, self.item(depth)?)))
                .collect::<Result<_, _>>()
                .map(Item::Map),
            6 => Ok(Item::Tag(argument, Box::new(self.item(depth)?))),
            _ => Err(Malformed),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Writes CBOR, for tests to build inputs with.

    use proptest::prelude::*;

    use super::{Item, MAX_DEPTH, Malformed};

    fn head(major: u8, argument: usize) -> Vec<u8> {
        let major = major << 5;
        let argument = u64::try_from(argument).unwrap();
        match argument {
            0..=23 => vec![major | u8::try_from(argument).unwrap()],
            24..=0xff => vec![major | 0x18, u8::try_from(argument).unwrap()],
            0x100..=0xffff => {
                let mut out = vec![major | 0x19];
                out.extend(u16::try_from(argument).unwrap().to_be_bytes());
                out
            }
            _ => {
                let mut out = vec![major | 0x1a];
                out.extend(u32::try_from(argument).unwrap().to_be_bytes());
                out
            }
        }
    }

    pub(crate) fn uint(value: usize) -> Vec<u8> {
        head(0, value)
    }

    pub(crate) fn bytes(value: &[u8]) -> Vec<u8> {
        let mut out = head(2, value.len());
        out.extend(value);
        out
    }

    pub(crate) fn text(value: &str) -> Vec<u8> {
        let mut out = head(3, value.len());
        out.extend(value.as_bytes());
        out
    }

    pub(crate) fn array(items: &[Vec<u8>]) -> Vec<u8> {
        let mut out = head(4, items.len());
        for item in items {
            out.extend(item);
        }
        out
    }

    pub(crate) fn map(fields: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut out = head(5, fields.len());
        for (name, value) in fields {
            out.extend(text(name));
            out.extend(value);
        }
        out
    }

    pub(crate) fn described(item: &[u8]) -> Vec<u8> {
        let mut out = vec![0xd9, 0xd9, 0xf7];
        out.extend(item);
        out
    }

    #[test]
    fn every_kind_of_item_decodes() {
        let input = described(&map(&[
            ("n", uint(1000)),
            ("b", bytes(&[1, 2])),
            ("t", text("hé")),
            ("a", array(&[uint(0), uint(24), uint(300), uint(70_000)])),
        ]));
        let item = Item::decode(&input).unwrap();
        assert_eq!(item.is_described(), super::Described::Yes, "tagged");
        let mut fields = item.described().into_fields().unwrap();
        assert_eq!(fields.require("n"), Ok(Item::Unsigned(1000)), "number");
        assert_eq!(
            fields.require("b").unwrap().bytes(),
            Ok([1, 2].as_slice()),
            "bytes"
        );
        assert_eq!(fields.require("t"), Ok(Item::Text("hé")), "text");
        assert_eq!(
            fields.require("a").unwrap().into_items(),
            Ok(vec![
                Item::Unsigned(0),
                Item::Unsigned(24),
                Item::Unsigned(300),
                Item::Unsigned(70_000)
            ]),
            "array"
        );
        assert_eq!(fields.take("n"), None, "taken once");
        assert_eq!(fields.require("missing"), Err(Malformed), "absent");
    }

    #[test]
    fn eight_byte_arguments_decode() {
        let input = [0x1b, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            Item::decode(&input),
            Ok(Item::Unsigned(0x0102_0304_0506_0708)),
            "u64"
        );
    }

    #[test]
    fn what_this_module_does_not_read_is_refused() {
        for input in [
            vec![],
            vec![0x20],             // a negative integer
            vec![0xf6],             // null
            vec![0x5f, 0xff],       // an indefinite byte string
            vec![0x1c],             // a reserved argument
            vec![0x42, 1],          // a short byte string
            vec![0x62, 0xff, 0xfe], // text that is not UTF-8
            vec![0x00, 0x00],       // two items
            vec![0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], // a huge array
        ] {
            assert_eq!(Item::decode(&input), Err(Malformed), "{input:02x?}");
        }
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = |depth: usize| {
            let mut input = vec![0x81; depth - 1];
            input.push(0x00);
            input
        };
        assert!(Item::decode(&deep(MAX_DEPTH)).is_ok(), "as deep as allowed");
        assert_eq!(Item::decode(&deep(MAX_DEPTH + 1)), Err(Malformed), "deeper");
    }

    #[test]
    fn fields_need_text_keys_and_a_map() {
        assert!(
            Item::decode(&[0xa1, 0x00, 0x00])
                .unwrap()
                .into_fields()
                .is_err(),
            "number key"
        );
        assert!(Item::Unsigned(0).into_fields().is_err(), "not a map");
        assert!(Item::Unsigned(0).bytes().is_err(), "not bytes");
        assert!(Item::Unsigned(0).into_items().is_err(), "not an array");
        let other = Item::Tag(1, Box::new(Item::Unsigned(0)));
        assert_eq!(other.is_described(), super::Described::No, "another tag");
        assert_eq!(other.clone().described(), other, "kept");
    }

    proptest! {
        #[test]
        fn decoding_never_panics(input in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _decoded = Item::decode(&input);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Item;

    /// Decoding is total: it returns, whatever the input.
    #[kani::proof]
    #[kani::unwind(8)]
    fn decoding_is_total() {
        let bytes: [u8; 6] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        if let Some(input) = bytes.get(..len) {
            let _decoded = Item::decode(input);
        }
    }
}
