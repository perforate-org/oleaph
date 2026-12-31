//! What a node keeps of a shard beside its state, for calls of apps that only
//! read.

use std::sync::Arc;

use oleaph_consensus::{Reads, Replicated};
use oleaph_shard::{Reading, Source};
use oleaph_storage::{Access, Call, Deadline, Kept, Searched, Version, Witness};
use oleaph_watches::{Recorder, Shelf, Watches};

/// The index of a shard that a call may search, the results it may find and
/// leave there, and who notes what it reads.
#[derive(Debug, Clone, Default)]
pub(in crate::remote) struct Beside {
    index: Searched,
    /// Where results are kept, if they are.
    watches: Option<Arc<Watches>>,
    recorder: Option<Arc<Recorder>>,
}

impl Beside {
    /// What there is of the shard of `replica`, whose index is `index`.
    ///
    /// Results are kept where one replica answers. Those that answer together
    /// have to answer alike, down to the fuel that a call burned, and each
    /// would have kept others.
    pub(super) fn of<R: Replicated>(replica: &R, index: Searched) -> Self {
        let answers_alone = R::READS == Reads::Linearizable;
        Self {
            index,
            watches: answers_alone.then(|| replica.watches()).flatten(),
            recorder: None,
        }
    }

    /// The same, for a call of which `recorder` notes all that it reads.
    pub(super) fn noted_by(self, recorder: &Arc<Recorder>) -> Self {
        Self {
            recorder: Some(Arc::clone(recorder)),
            ..self
        }
    }

    pub(super) fn index(&self) -> Searched {
        self.index.clone()
    }

    /// Whether results of `call`, which `state` answers, may be kept: those of
    /// an app's call that only reads, and that no write waits for.
    pub(super) fn keeps<M>(&self, state: Reading<'_, M>, call: &Call) -> bool {
        self.watches.is_some()
            && state.source() == Source::Copy
            && call.access() == Access::Read
            && call.app_name().is_some()
    }

    /// Where the results of the call `of` an app are kept, if they are: it runs with `running`,
    /// and sees all of `state` up to the version at the moment.
    pub(super) fn shelf<M>(
        &self,
        state: Reading<'_, M>,
        (running, of): (&Kept, &Call),
        seen: (Version, Deadline),
    ) -> Option<Arc<Shelf>> {
        if !self.keeps(state, of) {
            return None;
        }
        let watches = Arc::clone(self.watches.as_ref()?);
        let results = Shelf::new(watches, running.worker(of)?, seen, self.recorder.clone());
        Some(Arc::new(results))
    }

    /// Who notes what a call reads that keeps its results in `results`, if any does.
    pub(super) fn witness<'a>(
        &'a self,
        results: Option<&'a Arc<Shelf>>,
    ) -> Option<&'a dyn Witness> {
        match (results, &self.recorder) {
            (Some(results), _) => Some(results.as_ref()),
            (None, Some(recorder)) => Some(recorder.as_ref()),
            (None, None) => None,
        }
    }
}
