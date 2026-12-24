//! Which of the lists of steps in a plan one is.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::plan::Step;
use crate::row::put_count;

/// The way to a list of steps from the outermost: which step of each list
/// on the way it is within, and which of the lists within that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Place(Vec<(u32, u32)>);

impl Place {
    /// The list `nth` of those within step `at` of this one.
    pub(crate) fn within(&self, at: u32, nth: u32) -> Self {
        let mut way = self.0.clone();
        way.push((at, nth));
        Self(way)
    }

    /// The list, out of the outermost; empty when it is not there.
    pub(crate) fn of(&self, outermost: Vec<Step>) -> Vec<Step> {
        let mut steps = outermost;
        for (at, nth) in &self.0 {
            let at = usize::try_from(*at).ok();
            let step = at.and_then(|at| steps.get_mut(at));
            let mut lists = step.map(Step::within).into_iter().flatten().zip(0..);
            let list = lists.find(|(_, number)| number == nth);
            steps = list
                .map(|(list, _)| std::mem::take(list))
                .unwrap_or_default();
        }
        steps
    }

    /// Appends it: `count u32 (u32(at) u32(nth))*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for part in self.0.iter().flat_map(|(at, nth)| [at, nth]) {
            out.extend_from_slice(&part.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let way = (0..reader.read::<u32>()?)
            .map(|_| Ok((reader.read()?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self(way))
    }
}
