//! The memories a tract is kept as: its graph, and, while that is written
//! afresh since the tract was cut, the graph of the whole and how far the
//! writing got.

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader};

use crate::id::Tract;

/// One of the memories a tract is kept as.
///
/// They go in this order, so that a tract is whole once its own graph is
/// in, whether or not it has the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a tract is kept as these three: another would be another format"
)]
pub enum Layer {
    /// How far the writing of its graph got.
    Reached,
    /// The graph of the tract it was cut from, which it goes by until its own
    /// is whole.
    Whole,
    /// The graph of its own.
    Own,
}

impl Layer {
    /// All of them, in order.
    pub(crate) const ALL: [Self; 3] = [Self::Reached, Self::Whole, Self::Own];

    /// The number it is written as.
    pub(crate) const fn number(self) -> u8 {
        match self {
            Self::Reached => 0,
            Self::Whole => 1,
            Self::Own => 2,
        }
    }
}

/// A memory of a tract: which tract, and which of its memories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sheet {
    tract: Tract,
    layer: Layer,
}

impl Sheet {
    /// How many bytes it is written as.
    pub(crate) const LEN: usize = Tract::LEN + 1;

    /// The memory `layer` of `tract`.
    pub(crate) const fn new(tract: Tract, layer: Layer) -> Self {
        Self { tract, layer }
    }

    /// Its tract.
    #[must_use]
    pub const fn tract(self) -> Tract {
        self.tract
    }

    /// Which of the tract's memories it is.
    #[must_use]
    pub const fn layer(self) -> Layer {
        self.layer
    }

    /// Appends `first u32 | last u32 | layer u8`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.tract.encode(out);
        out.push(self.layer.number());
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tract = Tract::decode(reader)?;
        let number = reader.read::<u8>()?;
        let mut layers = Layer::ALL.into_iter();
        let layer = layers.find(|layer| layer.number() == number);
        Ok(Self::new(tract, layer.ok_or(DecodeError::Tag(number))?))
    }
}

/// The memories of one tract.
#[derive(Debug, Clone)]
pub(crate) struct Layers<M>(BTreeMap<Layer, M>);

impl<M> Layers<M> {
    /// The memories of each tract among `sheets`.
    pub(crate) fn of(sheets: impl IntoIterator<Item = (Sheet, M)>) -> BTreeMap<Tract, Self> {
        let mut all: BTreeMap<Tract, Self> = BTreeMap::new();
        for (sheet, memory) in sheets {
            let layers = all
                .entry(sheet.tract)
                .or_insert_with(|| Self(BTreeMap::new()));
            let _none = layers.0.insert(sheet.layer, memory);
        }
        all
    }

    /// Takes out the memory `layer`, if it is there.
    pub(crate) fn take(&mut self, layer: Layer) -> Option<M> {
        self.0.remove(&layer)
    }
}
/// How much of a graph that comes from its pages is checked before it is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checking {
    /// All of it, down to each edge at both of its ends: another may have
    /// written it. It takes several times as long as reading it does.
    Whole,
    /// Its header alone: a graph wrote it here, and a checksum says that it is
    /// as it was written.
    Header,
}
