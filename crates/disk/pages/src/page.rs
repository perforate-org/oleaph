//! Pages and their numbers.

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use oleaph_cow::Id;

/// How many bytes a page holds.
pub const PAGE: usize = 4096;

/// The number of a page in the space, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageId(u64);

impl PageId {
    /// Page `number`.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl Id for PageId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0.to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(u64::from_be_bytes(key.try_into().ok()?)))
    }
}

/// `p7`.
impl fmt::Display for PageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "p{}", self.0)
    }
}

/// A page's bytes.
pub(crate) type Bytes = [u8; PAGE];

/// A page that was never written.
pub(crate) static ZEROS: Bytes = [0; PAGE];

/// A page as it was read: lent by the space that holds it in memory, or
/// shared with those last read from the files.
#[derive(Debug, Clone)]
pub struct Page<'a>(Held<'a>);

#[derive(Debug, Clone)]
enum Held<'a> {
    Lent(&'a Bytes),
    Shared(Arc<Bytes>),
}

impl<'a> Page<'a> {
    pub(crate) const fn lent(page: &'a Bytes) -> Self {
        Self(Held::Lent(page))
    }

    pub(crate) const fn shared(page: Arc<Bytes>) -> Self {
        Self(Held::Shared(page))
    }
}

impl Deref for Page<'_> {
    type Target = [u8; PAGE];

    fn deref(&self) -> &Bytes {
        match &self.0 {
            Held::Lent(page) => page,
            Held::Shared(page) => page,
        }
    }
}

/// A page's checksum: CRC-32C of its bytes.
pub(crate) fn checksum(page: &Bytes) -> u32 {
    crc32c::crc32c(page)
}
