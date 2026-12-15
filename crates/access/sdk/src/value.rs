//! Values, and the bytes a map keeps them as.

use crate::error::Malformed;

/// A map's value, kept as bytes.
///
/// Integers are kept in decimal, as Redis keeps them, so a counter that a
/// map writes is one that Redis `INCR` and a [`Guarded`](crate::Guarded)
/// batch add to, and Redis reads what a map wrote. A type of its own is
/// kept as its implementation says; schemas will generate them.
pub trait Value: Sized + Send + Sync {
    /// Its bytes.
    fn to_bytes(&self) -> Vec<u8>;

    /// The value `bytes` keep.
    ///
    /// # Errors
    ///
    /// When they keep no such value.
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed>;
}

/// A value that a shard adds to as it applies a write: an integer in
/// decimal. [`Guarded::add`](crate::Guarded::add) takes maps of these.
pub trait Counter: Value {}

impl Value for Vec<u8> {
    fn to_bytes(&self) -> Vec<u8> {
        self.clone()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        Ok(bytes)
    }
}

impl Value for String {
    fn to_bytes(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        Self::from_utf8(bytes).map_err(|_| Malformed::Utf8)
    }
}

impl Value for bool {
    fn to_bytes(&self) -> Vec<u8> {
        vec![if *self { b'1' } else { b'0' }]
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        match bytes.as_slice() {
            b"1" => Ok(true),
            b"0" => Ok(false),
            _ => Err(Malformed::Truth),
        }
    }
}

impl Value for i64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_string().into_bytes()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        oleaph_storage::integer(&bytes).ok_or(Malformed::Integer)
    }
}

impl Counter for i64 {}

impl Value for u64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_string().into_bytes()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        let text = std::str::from_utf8(&bytes).map_err(|_| Malformed::Integer)?;
        let value: Self = text.parse().map_err(|_| Malformed::Integer)?;
        // Decimal without a sign or leading zeros, as `to_bytes` writes.
        if value.to_string() == text {
            Ok(value)
        } else {
            Err(Malformed::Integer)
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Value as _;
    use crate::error::Malformed;

    proptest! {
        #[test]
        fn integers_round_trip_in_decimal(value: i64, unsigned: u64) {
            prop_assert_eq!(i64::from_bytes(value.to_bytes()), Ok(value));
            prop_assert_eq!(value.to_bytes(), value.to_string().into_bytes());
            prop_assert_eq!(u64::from_bytes(unsigned.to_bytes()), Ok(unsigned));
        }

        #[test]
        fn text_and_bytes_round_trip(text: String, bytes: Vec<u8>) {
            prop_assert_eq!(String::from_bytes(text.to_bytes()), Ok(text));
            prop_assert_eq!(Vec::<u8>::from_bytes(bytes.to_bytes()), Ok(bytes));
        }
    }

    #[test]
    fn only_canonical_decimal_reads_as_an_integer() {
        for bytes in [&b"01"[..], b"+1", b" 1", b"", b"-"] {
            assert_eq!(
                i64::from_bytes(bytes.to_vec()),
                Err(Malformed::Integer),
                "{bytes:?}"
            );
            assert_eq!(
                u64::from_bytes(bytes.to_vec()),
                Err(Malformed::Integer),
                "{bytes:?}"
            );
        }
        assert_eq!(
            u64::from_bytes(b"-1".to_vec()),
            Err(Malformed::Integer),
            "no sign"
        );
        assert!(bool::from_bytes(b"1".to_vec()).unwrap(), "one");
        assert!(!bool::from_bytes(b"0".to_vec()).unwrap(), "zero");
        assert_eq!(
            (true.to_bytes(), false.to_bytes()),
            (b"1".to_vec(), b"0".to_vec()),
            "truths"
        );
        assert_eq!(
            bool::from_bytes(b"2".to_vec()),
            Err(Malformed::Truth),
            "two"
        );
    }
}
