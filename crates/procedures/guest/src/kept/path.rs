//! The keys a structure has, apart from every other's.
//!
//! A scope is a path of names and keys, which lies in the app's area as
//! [`SCOPE`] and then a step for each: a tag that says what it is, and what
//! it names, which ends itself. A structure's own keys follow the tag of
//! its kind. So no two scopes share a key, and neither do two kinds of
//! structure over one scope, nor any of them and a [`Map::named`], whose
//! name is text and starts with no such byte.
//!
//! The JS SDK (`crates/procedures/js/src/scope.ts`) lays the same out.

use oleaph_data::{Key, KeyPart as _, Map, Value};

/// The first byte of every scope, which no text has.
const SCOPE: u8 = 0xFE;

/// What a step of a path is.
#[derive(Debug, Clone, Copy)]
enum Step {
    Name,
    Text,
    Integer,
    Bytes,
    Kind,
}

impl Step {
    const fn tag(self) -> u8 {
        match self {
            Self::Name => 1,
            Self::Text => 2,
            Self::Integer => 3,
            Self::Bytes => 4,
            Self::Kind => 5,
        }
    }
}

/// What a structure is, of those this crate has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standard {
    Map,
    Set,
    Cell,
    Volume,
    Journal,
    Queue,
    Limit,
}

impl Standard {
    /// The tag its keys follow: no [`Step`]'s.
    const fn tag(self) -> u8 {
        match self {
            Self::Map => 0x10,
            Self::Set => 0x11,
            Self::Cell => 0x12,
            Self::Volume => 0x13,
            Self::Journal => 0x14,
            Self::Queue => 0x15,
            Self::Limit => 0x16,
        }
    }
}

/// A path of names and keys: where a structure's keys lie.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Path {
    bytes: Vec<u8>,
}

impl Path {
    /// The path of the one name `name`.
    pub(crate) fn named(name: &str) -> Self {
        Self { bytes: vec![SCOPE] }.name(name)
    }

    /// The path for `key` within this one.
    pub(crate) fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        key.parts()
            .into_iter()
            .fold(self.clone(), |path, part| match part {
                ScopePart::Text(text) => path.step(Step::Text, text.as_bytes()),
                ScopePart::Integer(number) => {
                    path.step(Step::Integer, number.to_string().as_bytes())
                }
                ScopePart::Bytes(bytes) => path.step(Step::Bytes, bytes),
            })
    }

    /// The path in the plot `plot`.
    pub(crate) fn in_plot<P: Key>(&self, plot: &P) -> Self {
        let within = Map::<(), ()>::under(self.bytes.clone()).in_plot(plot);
        Self {
            bytes: within.prefix().to_vec(),
        }
    }

    /// The path to `name` within this one.
    pub(crate) fn name(self, name: &str) -> Self {
        self.step(Step::Name, name.as_bytes())
    }

    /// The path of a structure of the kind `kind` that lies here.
    pub(crate) fn kind(self, kind: &str) -> Self {
        self.step(Step::Kind, kind.as_bytes())
    }

    /// The bytes that every key under the path begins with.
    pub(crate) fn prefix(&self) -> &[u8] {
        &self.bytes
    }

    /// The keys of the structure `standard` that lies here.
    pub(crate) fn holding<K: Key, V: Value>(&self, standard: Standard) -> Map<K, V> {
        Map::under(self.under(standard))
    }

    /// What the keys of the structure `standard` that lies here begin with.
    pub(crate) fn under(&self, standard: Standard) -> Vec<u8> {
        let mut prefix = self.bytes.clone();
        prefix.push(standard.tag());
        prefix
    }

    /// The path a step further.
    fn step(mut self, step: Step, named: &[u8]) -> Self {
        self.bytes.push(step.tag());
        named.to_vec().put(&mut self.bytes);
        self
    }
}

/// A part of what a [`ScopeKey`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScopePart<'key> {
    /// Text, as a user's name is.
    Text(&'key str),
    /// An integer, as an id is.
    Integer(i128),
    /// Bytes, as a principal is.
    Bytes(&'key [u8]),
}

/// What a scope may be split by ([`Scope::of`](crate::Scope::of)): text, integers, bytes, and
/// tuples of them. A type of an app's own says which parts it is.
pub trait ScopeKey {
    /// Its parts: other keys have others.
    fn parts(&self) -> Vec<ScopePart<'_>>;
}

impl<K: ScopeKey + ?Sized> ScopeKey for &K {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        (**self).parts()
    }
}

impl ScopeKey for str {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        vec![ScopePart::Text(self)]
    }
}

impl ScopeKey for String {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        self.as_str().parts()
    }
}

impl ScopeKey for [u8] {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        vec![ScopePart::Bytes(self)]
    }
}

impl ScopeKey for Vec<u8> {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        self.as_slice().parts()
    }
}

/// Integers: the same whatever their width.
macro_rules! integers {
    ($($ty:ty),*) => {$(
        impl ScopeKey for $ty {
            fn parts(&self) -> Vec<ScopePart<'_>> {
                vec![ScopePart::Integer(i128::from(*self))]
            }
        }
    )*};
}

integers!(u8, u16, u32, u64, i8, i16, i32, i64, i128);

/// Tuples: the parts of each, in order.
macro_rules! tuple {
    ($($name:ident),+) => {
        impl<$($name: ScopeKey),+> ScopeKey for ($($name,)+) {
            fn parts(&self) -> Vec<ScopePart<'_>> {
                #[expect(non_snake_case, reason = "the names are the tuple's type parameters")]
                let ($($name,)+) = self;
                [$($name.parts()),+].concat()
            }
        }
    };
}

tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);
