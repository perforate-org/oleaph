//! Which overlays the merges under way are of.

use std::sync::{Arc, Weak};

use super::{Numbered, overlay_name};
use crate::layer::Overlay;
use crate::merge::Load;

/// Overlays next to each other, oldest first, that a merge is of.
#[derive(Debug)]
pub(super) struct Run(Vec<Arc<Numbered<Overlay>>>);

impl Run {
    /// Their files.
    pub(super) fn files(&self) -> impl Iterator<Item = &Overlay> {
        self.0.iter().map(|overlay| &overlay.file)
    }

    /// The names of their files.
    pub(super) fn names(&self) -> impl Iterator<Item = String> {
        self.0.iter().map(|overlay| overlay_name(overlay.number))
    }

    /// Where they are among `overlays`, if they all still are: those of another
    /// space may have the same numbers.
    pub(super) fn start_in(&self, overlays: &[Arc<Numbered<Overlay>>]) -> Option<usize> {
        let mut runs = overlays.windows(self.0.len().max(1));
        runs.position(|run| {
            let same = |(one, other)| Arc::ptr_eq(one, other);
            run.len() == self.0.len() && run.iter().zip(&self.0).all(same)
        })
    }

    /// How many they are.
    pub(super) const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether `overlay` is one of them.
    fn has(&self, overlay: &Arc<Numbered<Overlay>>) -> bool {
        self.0.iter().any(|own| Arc::ptr_eq(own, overlay))
    }
}

/// The runs of the merges under way: each until whoever carries its merge out
/// lets go of it, installed or not.
#[derive(Debug, Default)]
pub(super) struct Claims(Vec<Weak<Run>>);

impl Claims {
    /// `overlays` are of a merge from now on.
    pub(super) fn claim(&mut self, overlays: &[Arc<Numbered<Overlay>>]) -> Arc<Run> {
        let run = Arc::new(Run(overlays.to_vec()));
        self.0.retain(|other| other.strong_count() > 0);
        self.0.push(Arc::downgrade(&run));
        run
    }

    /// `overlays` as a plan is to see them.
    pub(super) fn loads(&self, overlays: &[Arc<Numbered<Overlay>>]) -> Vec<Load> {
        let under_way: Vec<Arc<Run>> = self.0.iter().filter_map(Weak::upgrade).collect();
        let load = |overlay: &Arc<Numbered<Overlay>>| {
            if under_way.iter().any(|run| run.has(overlay)) {
                Load::Claimed
            } else {
                Load::Free(overlay.file.count())
            }
        };
        overlays.iter().map(load).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Claims;

    #[test]
    fn a_claim_goes_once_its_merge_is_over() {
        let mut claims = Claims::default();
        let [first, second] = [(); 2].map(|()| claims.claim(&[]));
        assert_eq!(claims.0.len(), 2, "both are under way");
        drop(first);
        let third = claims.claim(&[]);
        assert_eq!(claims.0.len(), 2);
        drop((second, third));
    }
}
