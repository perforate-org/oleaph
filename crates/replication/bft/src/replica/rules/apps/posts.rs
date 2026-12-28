//! What the apps published and logged at a height: each member's node hands
//! it to those who listen and keeps the logs, and the state keeps none of it.

use oleaph_storage::{AppName, LogEntry, Published};

use crate::view::Height;

/// A message an app of a shard published, as every member of the shard's
/// committee tells it alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posted {
    height: Height,
    place: u32,
    app: AppName,
    published: Published,
}

impl Posted {
    /// The message `published` that `app` published, the `place`-th that
    /// was at `height`.
    #[must_use]
    pub const fn new(height: Height, place: u32, app: AppName, published: Published) -> Self {
        Self {
            height,
            place,
            app,
            published,
        }
    }

    /// Where it comes among what the shard's apps publish: the height
    /// it was published at, and its place among those published there.
    /// Later ones come higher.
    #[must_use]
    pub const fn order(&self) -> (Height, u32) {
        (self.height, self.place)
    }

    /// The app that published it.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The message.
    #[must_use]
    pub const fn published(&self) -> &Published {
        &self.published
    }
}

/// What was published at the height a ledger applies, until its member
/// takes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Posts(Vec<Posted>);

impl Posts {
    /// None.
    pub(super) const fn new() -> Self {
        Self(Vec::new())
    }

    /// Adds the message `published` that `app` published at `height`,
    /// the one applied now.
    pub(super) fn add(&mut self, height: Height, app: &AppName, published: &Published) {
        // No height's fuel publishes that many.
        let place = u32::try_from(self.0.len()).unwrap_or(u32::MAX);
        let posted = Posted::new(height, place, app.clone(), published.clone());
        self.0.push(posted);
    }

    /// What was added, in order, which it forgets.
    pub(super) fn take(&mut self) -> Vec<Posted> {
        std::mem::take(&mut self.0)
    }
}

/// What the apps logged at the height a ledger applies, until its member
/// takes it. It is no part of what the members agree on.
#[derive(Debug, Clone, Default)]
pub(super) struct Logs(Vec<(AppName, LogEntry)>);

impl PartialEq for Logs {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Logs {}

impl Logs {
    /// None.
    pub(super) const fn new() -> Self {
        Self(Vec::new())
    }

    /// Adds `entry`, which `app` logged.
    pub(super) fn add(&mut self, app: &AppName, entry: &LogEntry) {
        self.0.push((app.clone(), entry.clone()));
    }

    /// What was added, in order, which it forgets.
    pub(super) fn take(&mut self) -> Vec<(AppName, LogEntry)> {
        std::mem::take(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Command;

    use super::Logs;
    use crate::fixture::{tick, vouchers};
    use crate::replica::ledger::Ledger;
    use crate::replica::rules::fixture::{called, installed, said, shop};
    use crate::view::Height;

    /// What was published at the last height of `ledger`: the text, and
    /// where it comes.
    fn posted(ledger: &mut Ledger) -> Vec<(String, (Height, u32))> {
        let posted = ledger.take_posted();
        let told = posted.iter().map(|posted| {
            assert_eq!(posted.app(), &shop());
            assert_eq!(posted.published().channel(), "room");
            let said = format!("{:?}", posted.published().said());
            (said, posted.order())
        });
        told.collect()
    }

    #[test]
    fn a_ledger_tells_what_a_height_s_calls_published_in_order_once() {
        let mut ledger = installed();
        let calls: Vec<Command> = vec![called("post", "2"), called("post", "1")];
        let _settled = ledger.apply(&tick(1, calls), &vouchers());
        let at = ledger.height();
        let text = |said: &str| format!("Text({said:?})");
        let told = [
            (text("0"), (at, 0)),
            (text("1"), (at, 1)),
            (text("0"), (at, 2)),
        ];
        assert_eq!(posted(&mut ledger), told);
        assert_eq!(posted(&mut ledger), [], "taken");
    }

    /// What was logged at the last height of `ledger`.
    fn logged(ledger: &mut Ledger) -> Vec<Vec<String>> {
        let logged = ledger.take_logged();
        let told = logged.iter().map(|(app, entry)| {
            assert_eq!(app, &shop());
            said(entry)
        });
        told.collect()
    }

    #[test]
    fn a_ledger_tells_what_a_height_s_calls_logged_in_order_once() {
        let mut ledger = installed();
        let calls = vec![
            called("post", "2"),
            called("tells", "0"),
            called("post", "1"),
        ];
        let _settled = ledger.apply(&tick(1, calls), &vouchers());
        assert_eq!(logged(&mut ledger), [["posting 2"], ["posting 1"]]);
        assert_eq!(logged(&mut ledger), [[""; 0]; 0], "taken");
        assert_eq!(ledger.take_posted().len(), 3);
    }

    #[test]
    fn a_ledger_forgets_what_the_height_before_logged() {
        let mut ledger = installed();
        for (nonce, commands) in [(1, vec![called("post", "1")]), (2, Vec::new())] {
            let _settled = ledger.apply(&tick(nonce, commands), &vouchers());
        }
        assert_eq!(logged(&mut ledger), [[""; 0]; 0]);
    }

    /// Two members find the same, though one took what was logged.
    #[test]
    fn what_was_logged_is_no_part_of_what_members_agree_on() {
        let mut logs = Logs::new();
        assert_eq!(logs, Logs::new());
        let mut ledger = installed();
        let _settled = ledger.apply(&tick(1, vec![called("post", "1")]), &vouchers());
        for (app, entry) in ledger.take_logged() {
            logs.add(&app, &entry);
        }
        assert_eq!(logs, Logs::new());
        assert_eq!(logs.take().len(), 1);
    }

    #[test]
    fn a_ledger_forgets_what_the_height_before_published() {
        let mut ledger = installed();
        for (nonce, commands) in [(1, vec![called("post", "1")]), (2, Vec::new())] {
            let _settled = ledger.apply(&tick(nonce, commands), &vouchers());
        }
        assert_eq!(posted(&mut ledger), []);
    }
}
