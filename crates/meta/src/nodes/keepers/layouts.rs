//! The layouts of a cluster, one after another.
//!
//! What a layout asks for takes a while to be so. The one before it is kept
//! beside it, for readers to know where else a piece may be. Nothing is lost
//! by going by an old one: `specs/pieces` checks that.

use std::collections::BTreeSet;
use std::fmt;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use super::Keeper;
use super::layout::Layout;
use super::seating;

/// The key of the layouts.
pub(crate) const LAYOUTS: &[u8] = b"layouts";

/// The layout there is, if there are keepers enough for one, and the one
/// before it, with how many there have been.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layouts {
    version: u64,
    now: Option<Layout>,
    before: Option<Layout>,
}

/// The tags of a layout that may be absent.
const NONE: u8 = 0;
const SOME: u8 = 1;

impl Layouts {
    /// The layout there is.
    #[must_use]
    pub const fn now(&self) -> Option<&Layout> {
        self.now.as_ref()
    }

    /// The one before it, whose keepers may have pieces that those of the
    /// one there is do not have yet.
    #[must_use]
    pub const fn before(&self) -> Option<&Layout> {
        self.before.as_ref()
    }

    /// How many layouts there have been.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// The layouts with `keepers`, of whom those in `silent` have not
    /// answered for a while: `None` when they are as they should be.
    ///
    /// The code goes by how many keepers there are, silent or not, so that
    /// an outage does not have every chunk coded anew. Seats go to those
    /// that answer, if they are enough for the code. Each gets seats by its
    /// room; no more pieces of a chunk lie in one region, or else one data
    /// center, than the code can spare, where the keepers allow it; and
    /// among such layouts it is one that moves the fewest pieces.
    #[must_use]
    pub fn next(&self, keepers: &[Keeper], silent: &BTreeSet<NodeId>) -> Option<Self> {
        let now = Layout::code_for(keepers.len())
            .and_then(|code| seating::seat(code, keepers, silent, self.now()));
        (now != self.now).then(|| Self {
            version: self.version.saturating_add(1),
            now,
            before: self.now.clone(),
        })
    }

    /// Whether they are the next after `other`.
    pub(crate) const fn follows(&self, other: &Self) -> bool {
        self.version == other.version.saturating_add(1)
    }

    /// Those the record `stored` holds: none yet when there is no record.
    pub(crate) fn from_record(stored: Option<&[u8]>) -> Result<Self, DecodeError> {
        let Some(bytes) = stored else {
            return Ok(Self::default());
        };
        let mut reader = Reader::new(bytes);
        let layouts = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(layouts)
    }

    /// The value of their record.
    pub(crate) fn record(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    /// Writes them as `version u64 | now | before`, each `0`, or `1` and
    /// the layout.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.version.to_le_bytes());
        for layout in [&self.now, &self.before] {
            match layout {
                None => out.push(NONE),
                Some(layout) => {
                    out.push(SOME);
                    layout.encode(out)?;
                }
            }
        }
        Ok(())
    }

    /// Reads what [`Layouts::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = reader.read()?;
        let mut layout = || match reader.read::<u8>()? {
            NONE => Ok(None),
            SOME => Layout::decode(reader).map(Some),
            other => Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            version,
            now: layout()?,
            before: layout()?,
        })
    }
}

/// The code of the layout there is, or `whole` without one, and how many
/// there have been.
impl fmt::Display for Layouts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.now() {
            Some(now) => write!(f, "{}", now.code())?,
            None => f.write_str("whole")?,
        }
        write!(f, " at layout {}", self.version)
    }
}
