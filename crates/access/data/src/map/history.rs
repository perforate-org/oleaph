//! The formats that the values of a map were kept in, and how one becomes
//! another.

use std::fmt;
use std::sync::Arc;

use crate::error::Malformed;
use crate::format::Format;
use crate::mark::{marked, unmarked};
use crate::steps::{Steps, Way};
use crate::value::Value;

type Up<V> = dyn Fn(Format, &[u8]) -> Result<V, Malformed> + Send + Sync;
type Down<V> = dyn Fn(&V, Format) -> Result<Vec<u8>, Malformed> + Send + Sync;

/// The last change of a map's values.
pub(crate) struct Changed<V> {
    /// It, and those before it that are known.
    steps: Steps,
    /// Reads a value of a format from before it.
    up: Option<Box<Up<V>>>,
    /// Keeps a value in a format from before it, as an app's area does.
    down: Option<Box<Down<V>>>,
}

/// How the values of a map are read and written, whichever format they are
/// in.
pub(crate) enum History<V> {
    /// The map is every key there is: a value is all of its bytes, those that
    /// say the format of another map's included.
    Whole,
    /// Values that no change made.
    First,
    Changed(Arc<Changed<V>>),
}

impl<V> Clone for History<V> {
    fn clone(&self) -> Self {
        match self {
            Self::Whole => Self::Whole,
            Self::First => Self::First,
            Self::Changed(last) => Self::Changed(Arc::clone(last)),
        }
    }
}

impl<V> fmt::Debug for History<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.newest().fmt(f)
    }
}

impl<V> History<V> {
    /// The format of what is written now.
    pub(crate) fn newest(&self) -> Format {
        match self {
            Self::Whole | Self::First => Format::FIRST,
            Self::Changed(last) => last.steps.newest(),
        }
    }

    /// Nothing, unless a change is not [said](Format::UNSAID).
    pub(crate) fn said(&self) -> Result<(), Malformed> {
        if self.newest() == Format::UNSAID {
            return Err(Malformed::Unsaid);
        }
        Ok(())
    }

    /// The changes that made them, if any did.
    pub(crate) fn steps(&self) -> Option<&Steps> {
        match self {
            Self::Whole | Self::First => None,
            Self::Changed(last) => Some(&last.steps),
        }
    }

    /// The steps of these and a change more, which made `format`.
    fn stepping(&self, format: Format, way: Way) -> Steps {
        let known = self.steps().cloned();
        known
            .unwrap_or_else(|| Steps::since(Format::FIRST))
            .and(format, way)
    }

    /// Whether a change made them.
    pub(crate) const fn is_changed(&self) -> bool {
        matches!(self, Self::Changed(_))
    }
}

impl<V: Value + 'static> History<V> {
    /// The values that `up` makes of these, in `format`, and `down` makes
    /// these of, if anything does.
    pub(crate) fn changed<W: Value + 'static>(
        self,
        format: Format,
        up: fn(V) -> W,
        down: Option<fn(&W) -> V>,
    ) -> History<W> {
        let way = if down.is_some() {
            Way::Back
        } else {
            Way::Forth
        };
        let steps = self.stepping(format, way);
        let before = self.clone();
        let down = down.map(|down| -> Box<Down<W>> {
            Box::new(move |value, older| before.write(&down(value), older))
        });
        let up = move |older, value: &[u8]| self.read_in(older, value).map(up);
        History::Changed(Arc::new(Changed {
            steps,
            up: Some(Box::new(up)),
            down,
        }))
    }

    /// The same values, which are in `format` once something was done with
    /// them.
    pub(crate) fn revisited(self, format: Format) -> Self {
        let steps = self.stepping(format, Way::Back);
        let before = self.clone();
        Self::Changed(Arc::new(Changed {
            steps,
            up: Some(Box::new(move |older, value| self.read_in(older, value))),
            down: Some(Box::new(move |value, older| before.write(value, older))),
        }))
    }
}

impl<V: Value> History<V> {
    /// The same values, all of them in `format`: how those from before were
    /// changed is not known any more.
    pub(crate) fn settled(format: Format) -> Self {
        Self::Changed(Arc::new(Changed {
            steps: Steps::since(format),
            up: None,
            down: None,
        }))
    }

    /// The value that an app's area keeps as `kept`.
    pub(crate) fn read(&self, kept: &[u8]) -> Result<V, Malformed> {
        if matches!(self, Self::Whole) {
            return V::from_bytes(kept.to_vec());
        }
        let (format, value) = unmarked(kept)?;
        self.read_in(format, value)
    }

    fn read_in(&self, format: Format, value: &[u8]) -> Result<V, Malformed> {
        self.said()?;
        if format == self.newest() {
            return V::from_bytes(value.to_vec());
        }
        let unknown = Malformed::Format(format);
        match self {
            // One that is newer than all of them no change before knows either.
            Self::Changed(last) => last.up.as_ref().ok_or(unknown)?(format, value),
            Self::Whole | Self::First => Err(unknown),
        }
    }

    /// What an app's area keeps of `value` while the app writes `format`:
    /// the value in the newest of its formats up to that one.
    pub(crate) fn write(&self, value: &V, format: Format) -> Result<Vec<u8>, Malformed> {
        self.said()?;
        match self {
            Self::Changed(last) if format < last.steps.newest() => {
                last.down.as_ref().ok_or(Malformed::Format(format))?(value, format)
            }
            Self::Whole => Ok(value.to_bytes()),
            Self::First | Self::Changed(_) => Ok(marked(self.newest(), value.to_bytes())),
        }
    }
}
