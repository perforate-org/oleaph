//! A part with the one it is packed over.

use super::{BadPart, Packed, hands};
use crate::command::body::Digest;

/// A part as whoever keeps it has it: packed, and with it the one it is
/// packed over, if it is over one. That one is over none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backed {
    packed: Packed,
    base: Option<Packed>,
}

impl Backed {
    /// `packed`, over what `find` finds of the digest it names; `None` when
    /// it finds none.
    ///
    /// # Errors
    ///
    /// Those of `find`.
    pub fn found<E>(
        packed: Packed,
        find: impl FnOnce(Digest) -> Result<Option<Packed>, E>,
    ) -> Result<Option<Self>, E> {
        let Some(named) = packed.base() else {
            return Ok(Some(Self { packed, base: None }));
        };
        Ok(find(named)?.map(|base| Self {
            packed,
            base: Some(base),
        }))
    }

    /// How many bytes the part holds, as [`Packed::length`].
    ///
    /// # Errors
    ///
    /// When it says none, or more than a part may.
    pub fn length(&self) -> Result<usize, BadPart> {
        self.packed.length()
    }

    /// The part.
    ///
    /// # Errors
    ///
    /// As [`Packed::unpack`], and when the one it is over is over another, or
    /// is not the one it names.
    pub fn unpack(&self) -> Result<Vec<u8>, BadPart> {
        self.base.as_ref().map_or_else(
            || self.packed.unpack(),
            |base| self.packed.unpack_over(base),
        )
    }

    /// What `parts` make in their order, unpacked on some of the machine's
    /// cores.
    pub(super) fn whole(parts: Vec<Self>) -> Result<Vec<u8>, BadPart> {
        let hands = hands(parts.len());
        let unpacked = oleaph_hands::split(parts, hands, |part| part.unpack())?;
        Ok(unpacked.concat())
    }
}
