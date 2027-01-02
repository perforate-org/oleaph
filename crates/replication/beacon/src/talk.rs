//! What members send one another of the secrets that they dealt.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use crate::hand::{Hand, Place, Share};
use crate::tree::Root;
use crate::wire::{put_count, put_place, read_count, read_place};

const HAND: u8 = 0;
const SHARES: u8 = 1;
const UNOPENED: u8 = 2;

/// What one member tells another of dealt secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Talk {
    /// The receiver's shares of the secrets that the sender dealt, in the deal
    /// of this root.
    Hand(Root, Box<Hand>),
    /// The sender's shares of the secrets at these places of these deals, each
    /// of which a height took: what `f + 1` members show opens them.
    Shares(Vec<(Root, Place, Share)>),
    /// Asks for the receiver's shares at these places.
    Unopened(Vec<(Root, Place)>),
}

impl Talk {
    /// The most shares that one brings or asks for.
    pub(crate) const MOST: usize = 1024;

    /// Writes a tag, and then the root of the deal and the hand, or the count of
    /// the places, `u32`, and each, `root | place u16`, with the share after it
    /// if there is one.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let mut bytes = Vec::new();
        match self {
            Self::Hand(root, hand) => {
                bytes.push(HAND);
                bytes.extend_from_slice(root.as_bytes());
                hand.encode(&mut bytes);
            }
            Self::Shares(shares) => {
                bytes.push(SHARES);
                put_count(&mut bytes, shares.len())?;
                for (root, place, share) in shares {
                    put_place(&mut bytes, (*root, *place))?;
                    share.encode(&mut bytes);
                }
            }
            Self::Unopened(places) => {
                bytes.push(UNOPENED);
                put_count(&mut bytes, places.len())?;
                for at in places {
                    put_place(&mut bytes, *at)?;
                }
            }
        }
        out.write_all(&bytes)
    }

    /// Reads what [`Talk::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is none, or brings more than one may.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            HAND => {
                let root = Root::decode(reader)?;
                Ok(Self::Hand(root, Box::new(Hand::decode(reader)?)))
            }
            SHARES => {
                let shares = (0..few(reader)?).map(|_| {
                    let (root, place) = read_place(reader)?;
                    Ok((root, place, Share::decode(reader)?))
                });
                Ok(Self::Shares(shares.collect::<Result<_, DecodeError>>()?))
            }
            UNOPENED => {
                let places = (0..few(reader)?).map(|_| read_place(reader));
                Ok(Self::Unopened(places.collect::<Result<_, _>>()?))
            }
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// How many places follow, as many as one may bring at most.
fn few(reader: &mut Reader<'_>) -> Result<usize, DecodeError> {
    let count = read_count(reader)?;
    if count > Talk::MOST {
        return Err(DecodeError::Invalid);
    }
    Ok(count)
}

#[cfg(test)]
mod tests;
