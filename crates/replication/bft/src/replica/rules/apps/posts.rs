//! What the apps published and logged at a height, and what its transactions
//! told: each member's node hands it to those who listen and keeps the logs,
//! and the state keeps none of it.

use std::collections::BTreeMap;

use oleaph_codec::{Reader, put_bytes};
use oleaph_shard::Shard;
use oleaph_storage::{AppName, LogEntry, Prefix, Published};

use crate::view::Height;

/// Something said on a shard, as every member of the shard's committee tells
/// it alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posted {
    height: Height,
    place: u32,
    /// The part of the shard it was said on, if that is not all one space's.
    area: Option<Prefix>,
    posting: Posting,
}

/// Who said something on a shard, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a node hands each to those who listen for it, so a new one must fail to build until a node does"
)]
pub enum Posting {
    /// An app published this message.
    App(AppName, Published),
    /// The transactions of a height [told](oleaph_storage::Telling) these
    /// messages: one after another, in the order they committed, each
    /// length prefixed.
    Told(Vec<u8>),
}

impl Posting {
    /// The messages that `told`, of [`Posting::Told`], is made of, in order.
    pub fn messages(told: &[u8]) -> impl Iterator<Item = &[u8]> {
        let mut reader = Reader::new(told);
        // What is not whole ends it: no member made it.
        std::iter::from_fn(move || reader.bytes().ok())
    }
}

impl Posted {
    /// `posting`, said on `area` if that is a part of the shard, the
    /// `place`-th that was at `height`.
    #[must_use]
    pub const fn new(
        (height, place): (Height, u32),
        area: Option<Prefix>,
        posting: Posting,
    ) -> Self {
        Self {
            height,
            place,
            area,
            posting,
        }
    }

    /// Where it comes among what is said on the shard: the height it was said
    /// at, and its place among what was there. Later ones come higher.
    #[must_use]
    pub const fn order(&self) -> (Height, u32) {
        (self.height, self.place)
    }

    /// The part of the shard it was said on, if that is not all one space's.
    #[must_use]
    pub const fn area(&self) -> Option<&Prefix> {
        self.area.as_ref()
    }

    /// Who said it, and what.
    #[must_use]
    pub const fn posting(&self) -> &Posting {
        &self.posting
    }
}

/// What was said at the height a ledger applies, until its member takes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Posts {
    published: Vec<(Option<Prefix>, AppName, Published)>,
    /// What transactions told, by the part of the shard: a height may take far
    /// more of them than a node may have waiting for another, so that what
    /// those of one space told goes as one.
    told: BTreeMap<Option<Prefix>, Vec<u8>>,
}

impl Posts {
    /// None.
    pub(super) const fn new() -> Self {
        Self {
            published: Vec::new(),
            told: BTreeMap::new(),
        }
    }

    /// Adds the message `published` that `app` published, one of `area` if
    /// that is a part of the shard.
    pub(super) fn add(&mut self, (area, app): (Option<&Prefix>, &AppName), published: &Published) {
        let published = (area.cloned(), app.clone(), published.clone());
        self.published.push(published);
    }

    /// Adds `message`, which a transaction told on `area`, if that is a part
    /// of the shard.
    pub(super) fn tell(&mut self, area: Option<&Prefix>, message: &[u8]) {
        let told = self.told.entry(area.cloned()).or_default();
        // None is as long as a length may say.
        let _put = put_bytes(told, message);
    }

    /// What was added, in order, as said at `height`, which it forgets.
    pub(super) fn take(&mut self, height: Height) -> Vec<Posted> {
        let Self { published, told } = std::mem::take(self);
        let published = published
            .into_iter()
            .map(|(area, app, published)| (area, Posting::App(app, published)));
        let told = told
            .into_iter()
            .map(|(area, told)| (area, Posting::Told(told)));
        // No height's fuel publishes as many as there are places.
        let places = (0..u32::MAX).zip(published.chain(told));
        places
            .map(|(place, (area, posting))| Posted::new((height, place), area, posting))
            .collect()
    }
}

/// What a call of an app left to be logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Logged {
    /// The part of the shard whose app it is, if it is not the shard's own.
    area: Option<Prefix>,
    app: AppName,
    entry: LogEntry,
}

impl Logged {
    /// Has the node keep it as logged on `shard`.
    pub(crate) fn keep(&self, shard: &Shard) {
        let on = (shard.space(), shard.id().get());
        oleaph_storage::log(on, (self.area.as_ref(), &self.app), self.entry.clone());
    }

    /// What was logged.
    #[cfg(test)]
    pub(crate) const fn entry(&self) -> &LogEntry {
        &self.entry
    }
}

/// What the apps logged at the height a ledger applies, until its member
/// takes it. It is no part of what the members agree on.
#[derive(Debug, Clone, Default)]
pub(super) struct Logs(Vec<Logged>);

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

    /// Adds `entry`, which `app` logged, one of `area` if that is a part of
    /// the shard.
    pub(super) fn add(&mut self, (area, app): (Option<&Prefix>, &AppName), entry: &LogEntry) {
        self.0.push(Logged {
            area: area.cloned(),
            app: app.clone(),
            entry: entry.clone(),
        });
    }

    /// What was added, in order, which it forgets.
    pub(super) fn take(&mut self) -> Vec<Logged> {
        std::mem::take(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_crypto::Principal;
    use oleaph_shard::{ShardId, ShardState};
    use oleaph_storage::{Command, Draft, Finished, Telling, Version, WriteBatch};

    use super::{Logs, Posted, Posting};
    use crate::fixture::{caller, tick, vouchers};
    use crate::replica::ledger::Ledger;
    use crate::replica::rules::fixture::{called, install, installed, interpreting, said, shop};
    use crate::replica::{Residence, Shared, Tenancy, Tenant};
    use crate::view::Height;

    /// What was published at the last height of `ledger`: the text, and
    /// where it comes.
    fn posted(ledger: &mut Ledger) -> Vec<(String, (Height, u32))> {
        let posted = ledger.take_posted();
        let told = posted.iter().map(|posted| {
            let Posting::App(app, published) = posted.posting() else {
                panic!("an app published it: {posted:?}");
            };
            assert_eq!((app, published.channel()), (&shop(), "room"));
            (format!("{:?}", published.said()), posted.order())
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

    #[test]
    fn a_ledger_tells_what_a_height_s_transactions_told_after_what_apps_published() {
        let mut ledger = installed();
        let telling = |message: &str| {
            let mut draft = Draft::new(Version::ZERO);
            draft.tell(Telling::new("home", message).unwrap());
            match draft.finish() {
                Finished::Writes(transaction) => Command::Txn(transaction),
                Finished::Reads(reads) => panic!("it tells: {reads:?}"),
            }
        };
        let calls = vec![telling("b"), called("post", "1"), telling("a")];
        let _settled = ledger.apply(&tick(1, calls), &vouchers());
        let posted = ledger.take_posted();
        let places: Vec<_> = posted.iter().map(Posted::order).collect();
        assert_eq!(places, [(ledger.height(), 0), (ledger.height(), 1)]);
        let [app, told] = &posted[..] else {
            panic!("two of them: {posted:?}");
        };
        assert!(matches!(app.posting(), Posting::App(..)));
        let said = b"\x01\0\0\0b\x01\0\0\0a";
        assert_eq!(told.posting(), &Posting::Told(said.to_vec()));
        assert_eq!(told.area(), None);
        assert!(Posting::messages(said).eq([b"b", b"a"]));
        let _later = ledger.apply(&tick(4, Vec::new()), &vouchers());
        assert_eq!(ledger.take_posted(), [], "of that height alone");
    }

    /// What was logged at the last height of `ledger`.
    fn logged(ledger: &mut Ledger) -> Vec<Vec<String>> {
        let logged = ledger.take_logged();
        let told = logged.iter().map(|logged| {
            assert_eq!((&logged.area, &logged.app), (&None, &shop()));
            said(&logged.entry)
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

    /// Two spaces that share the shard may each have an app of the name.
    #[test]
    fn a_ledger_tells_of_which_part_of_the_shard_the_app_is_that_logged() {
        let tenant = Tenant::new(7);
        let of = |command: Command| command.under(&tenant.prefix()).unwrap();
        let writer = Principal::of(&caller().verifying_key());
        let opened = Residence::opened(Tenancy::new([writer]));
        let record = opened.put(tenant, WriteBatch::new()).unwrap();
        let mut state = ShardState::default();
        for (version, command) in [(1, Command::Kv(record)), (2, of(install()))] {
            let _applied = state.apply(Version::new(version), command).unwrap();
        }
        interpreting();
        let shared = Shared::new(ShardId::new(2));
        let mut ledger = Ledger::new(state).ruled(Arc::new(shared));
        let calls = vec![of(called("post", "0"))];
        let _settled = ledger.apply(&tick(1, calls), &vouchers());
        let logged = ledger.take_logged().into_iter();
        let told: Vec<_> = logged
            .map(|it| (it.area, it.app, said(&it.entry)))
            .collect();
        let line = vec!["posting 0".to_owned()];
        assert_eq!(told, [(Some(tenant.prefix()), shop(), line)]);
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
        for logged in ledger.take_logged() {
            logs.add((None, &logged.app), &logged.entry);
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
