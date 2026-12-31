//! Has the node's CFT replicas that failed opened again, and tells what their
//! disks lost.

use oleaph_logs::{Journal, Level};
use oleaph_net::Inbox;
use oleaph_raft::Notice;
use tokio::task::{JoinSet, spawn_blocking};

use super::EVERY;
use crate::complaints::complain;

/// Opens the replicas of `inbox`'s store that failed again, as often as it
/// lets them be, and notes in `journal` what became of them, until `task` is
/// dropped. What an operator has to look into goes to stderr too.
pub(super) fn mend(task: &mut JoinSet<()>, inbox: Inbox, journal: Journal) {
    let _started = task.spawn(async move {
        let mut looks = tokio::time::interval(EVERY);
        let mut failure = None;
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let _now = looks.tick().await;
            let inbox = inbox.clone();
            // It reads whole states from the disk.
            let Ok(mended) = spawn_blocking(move || inbox.mend()).await else {
                continue;
            };
            let (told, failed) = match mended {
                Ok(told) => (told, None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            };
            // Once, however often it fails so.
            if let Some(what) = failed.as_ref().filter(|_| failed != failure) {
                drop(complain(what).await);
            }
            failure = failed;
            for notice in told {
                tell(&notice, &journal).await;
            }
        }
    });
}

/// Tells of `notice`.
async fn tell(notice: &Notice, journal: &Journal) {
    if matches!(notice, Notice::Mended { .. }) {
        journal.note(Level::Info, &notice.to_string());
    } else {
        // Nobody may read stderr; the journal has it.
        drop(complain(&notice.to_string()).await);
    }
}
