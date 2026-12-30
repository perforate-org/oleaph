//! The body a controller had the members make ready, put together apart
//! from the ledger.
//!
//! Unpacking tens of megabytes takes a fraction of a second, for which no
//! height would apply. So a member puts the body together on a thread of its
//! own once it is told to make it ready, and has it when the list comes that
//! installs it. What a manifest's parts make follows from their digests
//! alone, so a member that has to put them together then, as it took the
//! state from the others since, comes to the same.

use std::sync::{Arc, OnceLock};
use std::thread;

use oleaph_storage::{Backed, Digest, Manifest, Sizes, Unmade};

/// The body last told to be made ready, if there is one still to be
/// installed.
#[derive(Debug, Clone, Default)]
pub(super) struct Making(Option<Arc<Work>>);

/// A body being put together, or made.
#[derive(Debug)]
struct Work {
    manifest: Manifest,
    parts: Vec<Backed>,
    made: OnceLock<Result<Arc<[u8]>, Unmade>>,
}

impl Making {
    /// None.
    pub(super) const NONE: Self = Self(None);

    /// Begins to put together the body of `manifest`, whose parts are
    /// `parts`, and to make it ready to run.
    ///
    /// # Errors
    ///
    /// When the parts are not such as make a body of a size it may have.
    pub(super) fn begin(manifest: Manifest, parts: Vec<Backed>) -> Result<Self, Unmade> {
        Manifest::measure(&parts, &Sizes::DEFAULT)?;
        let work = Arc::new(Work {
            manifest,
            parts,
            made: OnceLock::new(),
        });
        let apart = Arc::clone(&work);
        let begun = thread::Builder::new()
            .name("oleaph-body".to_owned())
            .spawn(move || apart.ready());
        // A member that cannot start the thread does it at once.
        if begun.is_err() {
            work.ready();
        }
        Ok(Self(Some(work)))
    }

    /// Whether it is of the body of `manifest`.
    pub(super) fn is_of(&self, manifest: &Manifest) -> bool {
        let work = self.0.as_ref();
        work.is_some_and(|work| work.manifest == *manifest)
    }

    /// Forgets the body unless `held` says so of each of its parts.
    pub(super) fn keep_while(&mut self, held: impl Fn(&Digest) -> bool) {
        let gone = |work: &mut Arc<Work>| !work.manifest.parts().iter().all(&held);
        drop(self.0.take_if(gone));
    }

    /// The body of `manifest`, which this waits for while another thread
    /// makes it, or why the parts make none: `None` when it was not begun.
    pub(super) fn body(&self, manifest: &Manifest) -> Option<Result<Arc<[u8]>, Unmade>> {
        let work = self.0.as_ref()?;
        (work.manifest == *manifest).then(|| work.body())
    }

    /// Waits for the thread to be done with the body.
    #[cfg(test)]
    pub(super) fn wait(&self) {
        let busy = |work: &Arc<Work>| Arc::strong_count(work) > 1;
        while self.0.as_ref().is_some_and(busy) {
            thread::yield_now();
        }
    }
}

impl Work {
    /// Has the process make the body ready, which the controller asks each
    /// member of later. Parts that make another body are never ready.
    fn ready(&self) {
        if let Ok(body) = self.body() {
            let _begun = oleaph_storage::prepare(self.manifest.body(), body);
        }
    }

    fn body(&self) -> Result<Arc<[u8]>, Unmade> {
        let make = || self.manifest.make(self.parts.clone(), &Sizes::DEFAULT);
        self.made.get_or_init(|| make().map(Arc::from)).clone()
    }
}

/// Always alike: it only spares work.
impl PartialEq for Making {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Making {}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use oleaph_storage::{Backed, Digest, Manifest, Packed};

    use super::Making;

    #[test]
    fn a_body_begun_on_is_had_for_its_manifest_while_its_parts_are_held() {
        let of = |body: &[u8]| {
            let (manifest, cut) = Manifest::of(body);
            let none = |_| Ok::<_, Infallible>(None);
            let parts = cut.into_iter().map(Packed::plain);
            let parts = parts.filter_map(|part| Backed::found(part, none).unwrap());
            (manifest, parts.collect::<Vec<_>>())
        };
        let (manifest, parts) = of(b"begun on");
        let mut making = Making::begin(manifest.clone(), parts.clone()).unwrap();
        let made = making.body(&manifest).unwrap().unwrap();
        assert_eq!(&*made, b"begun on");
        let (other, _) = of(b"another");
        assert!(making.is_of(&manifest) && !making.is_of(&other));
        assert!(!Making::NONE.is_of(&manifest));
        assert_eq!(making.body(&other), None);
        assert_eq!(Making::NONE.body(&manifest), None);
        assert_eq!(making, Making::NONE, "it only spares work");
        making.keep_while(|part| *part == Digest::component(b"begun on"));
        assert!(making.body(&manifest).is_some());
        making.keep_while(|_| false);
        assert_eq!(making.body(&manifest), None);
        // The parts of another body make none of this manifest's.
        let wrong = Making::begin(other.clone(), parts).unwrap();
        assert!(wrong.body(&other).unwrap().is_err());
    }
}
