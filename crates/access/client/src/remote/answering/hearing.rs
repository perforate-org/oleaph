//! What a node asks of Byzantine fault tolerant shards about the words of apps
//! on whom a key speaks for, as [`Call::Hearing`](crate::remote::Call::Hearing).
//!
//! ```text
//! asked = 1 u64(since) bytes(word) | 2 bytes(hearsay) | 3 bytes(word)
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Signature;
use oleaph_storage::Deadline;

use crate::remote::HEARING;

/// Who says that a word counts no more.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ending {
    /// The key that it lets speak, by this signature of its
    /// [farewell](oleaph_crypto::Word::farewell).
    Key(Box<Signature>),
    /// The app that gave it, among its keys.
    App,
}

const SAID: u8 = 1;
const TOLD: u8 = 2;
const STANDS: u8 = 3;

/// What is asked about an app's word.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hearing {
    /// What the app, which is on the shard that is asked, says of this word, as
    /// `oleaph_crypto::Word` encodes it, by what its committee vouches for at
    /// this moment or later: a [`Reply::Certified`](crate::remote::Reply::Certified),
    /// or [`Reply::Uncertified`](crate::remote::Reply::Uncertified) when it says
    /// nothing of it.
    Said(Vec<u8>, Deadline),
    /// To hear what became of a word, as `oleaph_bft::Hearsay` encodes it: a
    /// [`Noted::Taken`](crate::remote::Noted::Taken), or a
    /// [`Noted::Refused`](crate::remote::Noted::Refused) when that is no news to
    /// it, or does not check out.
    Told(Vec<u8>),
    /// Whether the shard that is asked takes requests under this word, encoded as
    /// that of [`Hearing::Said`]: a [`Noted::Heard`](crate::remote::Noted::Heard)
    /// if it does, and as it refuses such a request if not.
    Stands(Vec<u8>),
}

impl Hearing {
    /// Appends the question, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(HEARING);
        match self {
            Self::Said(word, since) => {
                out.push(SAID);
                out.extend_from_slice(&since.nanos().to_le_bytes());
                put_bytes(out, word)
            }
            Self::Told(hearsay) => {
                out.push(TOLD);
                put_bytes(out, hearsay)
            }
            Self::Stands(word) => {
                out.push(STANDS);
                put_bytes(out, word)
            }
        }
    }

    /// Reads what [`Hearing::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SAID => {
                let since = Deadline::from_nanos(reader.read()?);
                Ok(Self::Said(reader.bytes()?.to_vec(), since))
            }
            TOLD => Ok(Self::Told(reader.bytes()?.to_vec())),
            STANDS => Ok(Self::Stands(reader.bytes()?.to_vec())),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
