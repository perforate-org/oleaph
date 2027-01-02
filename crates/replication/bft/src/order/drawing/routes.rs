//! The parts of one app that lately drew random values.

use crate::view::Time;

/// How many routes that differ in one place alone are taken to be one, whatever
/// it says there: it is then a name or a number, as in `/users/ann/ticket`.
const ALIKE: usize = 3;

/// A route, with `None` where it may say anything.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern(Vec<Option<Box<[u8]>>>);

impl Pattern {
    fn covers(&self, route: &[Box<[u8]>]) -> bool {
        let mut parts = self.0.iter().zip(route);
        self.0.len() == route.len()
            && parts.all(|(own, part)| own.as_ref().is_none_or(|own| own == part))
    }

    /// The one place where `other` differs from this, if there is one.
    fn apart(&self, other: &Self) -> Option<usize> {
        if self.0.len() != other.0.len() {
            return None;
        }
        let parts = self.0.iter().zip(&other.0).enumerate();
        let mut places = parts.filter(|(_, (own, part))| own != part);
        let (place, _) = places.next()?;
        places.next().is_none().then_some(place)
    }

    /// The same, which may say anything at `open`.
    fn opened(self, open: usize) -> Self {
        let parts = self.0.into_iter().enumerate();
        Self(
            parts
                .map(|(place, part)| part.filter(|_| place != open))
                .collect(),
        )
    }
}

/// The routes that drew, and when each last did.
#[derive(Debug, Default)]
pub(super) struct Routes(Vec<(Pattern, Time)>);

impl Routes {
    /// Learns that `route` drew at `now`.
    pub(super) fn learn(&mut self, route: Vec<Box<[u8]>>, now: Time) {
        let mut seen = self.0.iter_mut();
        if let Some((_, last)) = seen.find(|(known, _)| known.covers(&route)) {
            *last = now;
            return;
        }
        let new = Pattern(route.into_iter().map(Some).collect());
        let alike = |place: &usize| {
            let others = self.0.iter();
            let others = others.filter(|(known, _)| new.apart(known) == Some(*place));
            others.count().saturating_add(1) >= ALIKE
        };
        // What comes first is a method, or a procedure's name, and no name of
        // what there may be any number of.
        let open = (1..new.0.len()).find(alike);
        let new = match open {
            Some(place) => {
                let opened = new.opened(place);
                self.0.retain(|(known, _)| opened.apart(known) != open);
                opened
            }
            None => new,
        };
        self.0.push((new, now));
    }

    /// When `route` last drew, as far as this knows.
    pub(super) fn last(&self, route: &[Box<[u8]>]) -> Option<Time> {
        let known = self.0.iter().filter(|(known, _)| known.covers(route));
        known.map(|(_, last)| *last).max()
    }

    /// How many it holds.
    pub(super) const fn count(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests;
