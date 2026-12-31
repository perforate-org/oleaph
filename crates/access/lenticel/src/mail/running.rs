//! Whether a runner runs its daemon, for those who carry its mails.

use tokio::sync::watch;

/// Notes whether a runner runs its daemon, and each time a turn ends that a
/// mail started.
#[derive(Debug)]
pub(crate) struct Runs(watch::Sender<Option<u64>>);

impl Default for Runs {
    fn default() -> Self {
        Self(watch::Sender::new(None))
    }
}

impl Runs {
    /// The runner runs the daemon from now on.
    pub(crate) fn began(&self) {
        let _before = self.0.send_replace(Some(0));
    }

    /// It does not, or may not.
    pub(crate) fn stopped(&self) {
        let _before = self.0.send_replace(None);
    }

    /// A turn that a mail started ended.
    pub(crate) fn ended(&self) {
        self.0.send_modify(|turns| {
            *turns = turns.map(|turns| turns.wrapping_add(1));
        });
    }

    /// What tells of it.
    pub(crate) fn running(&self) -> Running {
        Running(self.0.subscribe())
    }
}

/// Tells whether a runner runs its daemon, and when a turn ended that a mail
/// started.
#[derive(Debug, Clone)]
pub struct Running(watch::Receiver<Option<u64>>);

impl Running {
    /// Waits until the runner runs the daemon: whether it ever may again.
    pub(super) async fn begins(&mut self) -> bool {
        self.0.wait_for(Option::is_some).await.is_ok()
    }

    /// Waits until it does not.
    pub(super) async fn stops(&mut self) {
        let _gone = self.0.wait_for(Option::is_none).await;
    }

    /// Waits until a turn ends that a mail started, or did since this was
    /// last asked: whether one ever may again.
    pub(super) async fn turns(&mut self) -> Turns {
        self.0
            .changed()
            .await
            .map_or(Turns::Over, |()| Turns::Ended)
    }
}

/// What comes of the turns that mails start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turns {
    /// One ended.
    Ended,
    /// None will any more: the runner is gone.
    Over,
}
