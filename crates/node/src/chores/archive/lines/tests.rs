//! Records of a shard whose committee is one member, on this machine.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_bft::dag::{Cadence, Config, Restart, Unfounded, Voter};
use oleaph_bft::{Change, ChangeCertificate, Epoch, Height, Interval, Ledger, Tenure, Time};
use oleaph_charter::Charter;
use oleaph_consensus::{NodeId, Replicated as _};
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_net::{BftReplica, Endpoint, Quic, Tidings, Wiring};
use oleaph_raft::{Archive, Broken};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Command, Deadline, Decide, Decision, Draft, Moments, Outcome, Prepare, Primary, SpaceId, TxnId,
    WriteBatch,
};
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::{AHEAD, Lines, lasting, ticked};
use crate::args::seating::Seating;
use crate::charter::Committees;
use crate::charter::chronicle::{Chronicle, Untold};
use crate::charter::founding;
use crate::charter::lineage::{Adoption, Removed};
use crate::charter::votes::Votes;
use crate::chores::archive::unsent;

const SHARD: ShardId = ShardId::new(40);
const KEPT: Duration = Duration::from_secs(7 * 86_400);
const MIB: usize = 1 << 20;
/// How many heights a member may make before one of its states shows: it
/// writes them behind.
const TRIES: usize = 10_000;

/// A shard of one member, which keeps a state every four heights, and the
/// archive it is recorded in.
struct Alone {
    dir: TempDir,
    replica: Arc<BftReplica>,
    committees: Committees,
    charter: Charter,
    _quic: Quic,
}

impl Alone {
    /// Starts a member that holds up to `trail` bytes of heights.
    fn start(trail: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let secret = NodeSecret::from_seed([1; 32]);
        let endpoint =
            Endpoint::bind("127.0.0.1:0".parse().unwrap(), &secret, BTreeMap::new()).unwrap();
        let transport = secret.public_key(KeyPurpose::Transport);
        let votes = Votes::new(dir.path());
        let vote = votes.next(Seating::Charter(SHARD)).unwrap();
        let at = endpoint.local_addr().unwrap();
        let line = format!("member 1 {at} {transport} {vote} alice");
        let charter = Charter::parse(&format!("shard 40\n{line}")).unwrap();

        let keyring = votes.of(SHARD).unwrap();
        let vouchers = founding::vouchers(&charter);
        let config = Config::follower(NodeId::new(1), vouchers)
            .led_by_all()
            .paced(Cadence::default());
        let pace = charter.pace();
        let options = oleaph_wal::Options::default();
        let home = dir.path().join("bft");
        let member = Restart::new(
            home,
            &options,
            Voter::new(config, keyring),
            &founded(&charter),
        )
        .and_then(|restart| restart.member(pace.rank()))
        .unwrap()
        .trailing(u64::try_from(trail).unwrap());
        let (births, _none) = mpsc::unbounded_channel();
        let quic = endpoint.transport();
        let caller = secret.signing_key(KeyPurpose::Caller);
        let wiring =
            Wiring::new(quic.clone(), SHARD, caller, Tidings::new(Arc::new(births))).unwrap();
        let replica = wiring.start(member, charter.first().peers().clone(), pace);
        Self {
            dir,
            committees: Committees::from([(SHARD, Arc::clone(&replica))]),
            replica,
            charter,
            _quic: quic,
        }
    }

    fn archive(&self) -> Archive {
        Archive::new(self.dir.path().join("archive"))
    }

    fn lines(&self) -> Lines {
        Lines::new(self.archive(), KEPT, self.dir.path().to_owned().into())
    }

    /// The record of the shard, which there is by now.
    fn chronicle(&self) -> Chronicle {
        Chronicle::all(&self.archive()).unwrap().remove(0)
    }

    /// Writes `value` to the key `a`: when the shard applied it.
    async fn put(&self, value: Vec<u8>) -> Time {
        let batch = WriteBatch::new().put("a", value);
        let _outcome = self.replica.propose(Command::Kv(batch)).await.unwrap();
        self.replica.now()
    }

    /// Makes heights until the member kept a state of after `last`, and a
    /// certificate shows it.
    async fn keep(&self, last: Height) -> Height {
        for _ in 0..TRIES {
            ticked(vec![Arc::clone(&self.replica)]).await;
            let picture = self.replica.picture();
            let height = picture.map(|picture| picture.state().height());
            if let Some(height) = height.filter(|height| *height > last) {
                ticked(vec![Arc::clone(&self.replica)]).await;
                ticked(vec![Arc::clone(&self.replica)]).await;
                return height;
            }
        }
        panic!("no state after {last} in {TRIES} heights");
    }

    /// The shard at `to`, as `chronicle` says.
    fn rewound(&self, chronicle: &Chronicle, to: Time) -> Result<Ledger, Untold> {
        let lineage = chronicle.lineage(founding::vouchers(&self.charter))?;
        chronicle.rewind(&founded(&self.charter), &lineage, to)
    }

    /// What `a` held at `to`, as `chronicle` says.
    fn then(&self, chronicle: &Chronicle, to: Time) -> Result<Option<Vec<u8>>, Untold> {
        let ledger = self.rewound(chronicle, to)?;
        let value = ledger.kv().get(b"a");
        let value = value.map_err(|error| Broken::Io(io::Error::other(error)))?;
        Ok(value.map(Cow::into_owned))
    }
}

/// The ledger of the shard before its first height.
fn founded(charter: &Charter) -> Ledger {
    let interval = Interval::new(NonZeroU64::new(4).unwrap());
    founding::ledger(charter, None).unwrap().every(interval)
}

/// `after` past `time`, as a node's clock says it.
fn clock(time: Time, after: Duration) -> SystemTime {
    let since = Duration::from_nanos(time.get()).saturating_add(after);
    UNIX_EPOCH.checked_add(since).unwrap()
}

/// The heights of the states `chronicle` holds.
fn states(chronicle: &Chronicle) -> Vec<Height> {
    let states = chronicle.states().unwrap();
    states.iter().map(|kept| kept.height()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_member_decided_waits_until_it_is_recorded() {
    let alone = Alone::start(8 * MIB);
    let put = alone.put(vec![1; MIB]).await;
    let much = u64::try_from(MIB).unwrap();
    assert!(unsent(&[], &alone.committees) >= much);
    let mut lines = alone.lines();
    for _ in 0..2 {
        lines
            .record(&alone.committees, clock(put, Duration::ZERO))
            .unwrap();
    }
    assert!(unsent(&[], &alone.committees) < much, "it lets go of it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_gives_a_shard_back_as_it_was() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let first = alone.put(b"1".to_vec()).await;
    let state = alone.keep(Height::ZERO).await;
    let second = alone.put(b"2".to_vec()).await;
    let now = clock(second, Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    let chronicle = alone.chronicle();
    assert_eq!(states(&chronicle), [state]);
    assert_eq!(chronicle.pages().unwrap().len(), 1, "they fit in one");
    assert_eq!(alone.then(&chronicle, first).unwrap().unwrap(), b"1");

    // A state is taken again a day after the last, not before.
    let kept = chronicle.states().unwrap()[0].time();
    let next = alone.keep(alone.replica.height()).await;
    let day = Duration::from_secs(86_400);
    lines.record(&alone.committees, clock(kept, day)).unwrap();
    assert_eq!(states(&chronicle), [state], "the last one serves");
    let later = clock(kept, day + Duration::from_nanos(1));
    lines.record(&alone.committees, later).unwrap();
    assert_eq!(states(&chronicle), [state, next]);
    assert_eq!(alone.then(&chronicle, first).unwrap().unwrap(), b"1");
    assert_eq!(alone.then(&chronicle, second).unwrap().unwrap(), b"2");
    let end = alone.then(&chronicle, alone.replica.now().after(day));
    let short = matches!(end, Err(Untold::Unfounded(Unfounded::Short(_))));
    assert!(short, "nothing shows a moment to come: {end:?}");

    // Once its first heights go, it begins with the state after them.
    let since = chronicle.states().unwrap()[1].time();
    let _trimmed = chronicle.trim(since, later).unwrap();
    let covered = chronicle.covered().unwrap().unwrap();
    assert_eq!(covered.since(), Some(since));
    assert_eq!(alone.then(&chronicle, since).unwrap().unwrap(), b"2");
    let early = alone.then(&chronicle, first);
    assert!(matches!(early, Err(Untold::Late(SHARD))), "{early:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_shows_a_shard_as_it_was_as_a_second_began() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let first = alone.put(b"1".to_vec()).await;
    let now = clock(first, Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    let state = alone.keep(alone.replica.height()).await;
    lines.record(&alone.committees, now).unwrap();
    let chronicle = alone.chronicle();
    assert!(states(&chronicle).contains(&state));
    let kept = chronicle.states().unwrap().pop().unwrap().time();
    let mut after = kept;
    for _ in 0..TRIES {
        if after.second() > kept.second() {
            break;
        }
        after = alone.put(b"2".to_vec()).await;
    }
    let _shown = alone.keep(alone.replica.height()).await;
    lines.record(&alone.committees, now).unwrap();

    let vouchers = founding::vouchers(&alone.charter);
    let lineage = chronicle.lineage(vouchers).unwrap();
    let founding = founded(&alone.charter);
    for at in [kept, after] {
        let began = Time::new(at.second() * 1_000_000_000);
        let before = Time::new(began.get() - 1);
        let then = alone.rewound(&chronicle, before).unwrap();
        let shown = chronicle.recollect(&founding, &lineage, at).unwrap();
        assert_eq!(shown.root(), then.attested(), "as {began:?} began");
    }

    // Without its first heights, it plays from the state before.
    let day = Duration::from_secs(86_400);
    let _trimmed = chronicle.trim(kept, clock(kept, day)).unwrap();
    assert!(chronicle.covered().unwrap().unwrap().since().is_some());
    let shown = chronicle.recollect(&founding, &lineage, after);
    assert!(shown.is_ok(), "{:?}", shown.err());
    let early = chronicle.recollect(&founding, &lineage, kept);
    assert!(matches!(early, Err(Untold::Late(SHARD))), "{early:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_another_shard_kept_is_none_to_start_from() {
    let (alone, other) = (Alone::start(64 * MIB), Alone::start(64 * MIB));
    let _one = alone.put(b"1".to_vec()).await;
    let _state = alone.keep(Height::ZERO).await;
    let last = alone.put(b"2".to_vec()).await;
    let _shown = alone.keep(alone.replica.height()).await;
    let mut lines = alone.lines();
    let now = clock(last, Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();

    // It kept its last state, the one to start from, after the shard did.
    let _forged = other.put(b"forged".to_vec()).await;
    let _kept = other.keep(Height::ZERO).await;
    let chronicle = alone.chronicle();
    let picture = other.replica.picture().unwrap();
    let (forged, inventory) = chronicle.keep(&picture, None).unwrap().unwrap();
    // What the archive holds is not written again.
    let mut records = fs::read_dir(alone.dir.path().join("archive/bft")).unwrap();
    let parts = records.next().unwrap().unwrap().path().join("part");
    let first = parts.join(inventory.parts().next().unwrap().to_string());
    let bytes = fs::read(&first).unwrap();
    fs::write(&first, b"held").unwrap();
    let _again = chronicle.keep(&picture, None).unwrap().unwrap();
    assert_eq!(fs::read(&first).unwrap(), b"held");
    fs::write(&first, bytes).unwrap();
    let to = alone.put(b"3".to_vec()).await;
    assert!(forged.time() <= to, "it would serve");
    let tried = chronicle.states().unwrap().pop();
    assert_eq!(tried, Some(forged), "before any other");
    let _more = alone.keep(alone.replica.height()).await;
    lines.record(&alone.committees, now).unwrap();
    assert_eq!(alone.then(&chronicle, to).unwrap().unwrap(), b"3");
}

#[test]
fn a_larger_state_serves_for_more_heights() {
    let mib = u64::try_from(MIB).unwrap();
    assert_eq!([0, 4, 5].map(lasting), [mib, mib, 5 << 18]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_is_due_once_there_is_as_much_to_play() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let _small = alone.put(b"1".to_vec()).await;
    let state = alone.keep(Height::ZERO).await;
    let now = clock(alone.replica.now(), Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    let line = lines.each.get_mut(&SHARD).unwrap();
    let parts = u64::try_from(line.state.as_ref().unwrap().inventory.parts().count()).unwrap();
    line.logged = lasting(parts);
    assert!(!line.is_due(now), "as long to read as to play");
    line.logged += 1;
    assert!(line.is_due(now));
    lines.record(&alone.committees, now).unwrap();
    let same = lines.each.get_mut(&SHARD).unwrap();
    assert!(same.logged > 0, "the member kept no later state");
    same.logged = 0;

    // Two files of heights, in one round.
    let pages = alone.chronicle().pages().unwrap().len();
    for byte in 0..6 {
        let _large = alone.put(vec![byte; MIB]).await;
    }
    let next = alone.keep(state).await;
    lines.record(&alone.committees, now).unwrap();
    let chronicle = alone.chronicle();
    assert_eq!(chronicle.pages().unwrap().len(), pages + 2);
    assert_eq!(states(&chronicle), [state, next]);
    let after = lines.each[&SHARD].logged;
    assert_eq!(after, 0, "that state is to play from");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_lets_go_of_moments_it_need_not_keep() {
    let alone = Alone::start(64 * MIB);
    let mut lines = Lines::new(
        alone.archive(),
        Duration::ZERO,
        alone.dir.path().to_owned().into(),
    );
    let _put = alone.put(b"1".to_vec()).await;
    let state = alone.keep(Height::ZERO).await;
    let now = alone.replica.now();
    lines
        .record(&alone.committees, clock(now, Duration::ZERO))
        .unwrap();
    assert_eq!(states(&alone.chronicle()), [state]);
    let next = alone.keep(state).await;
    let later = clock(now, Duration::from_secs(2 * 86_400));
    lines.record(&alone.committees, later).unwrap();
    assert_eq!(states(&alone.chronicle()), [next], "it serves them all");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_lost_heights_goes_on_from_a_state() {
    let alone = Alone::start(2 * MIB);
    let mut lines = alone.lines();
    let _small = alone.put(b"1".to_vec()).await;
    let state = alone.keep(Height::ZERO).await;
    let now = clock(alone.replica.now(), Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    for byte in 0..6 {
        let _large = alone.put(vec![byte; MIB]).await;
    }
    // A state after the large ones: nothing that follows it is lost.
    let next = alone.keep(alone.replica.height()).await;
    let chronicle = alone.chronicle();
    // A round takes no state while the replica keeps another: the next does.
    for _ in 0..TRIES {
        lines.record(&alone.committees, now).unwrap();
        if states(&chronicle).last() >= Some(&next) {
            break;
        }
        ticked(vec![Arc::clone(&alone.replica)]).await;
    }
    let kept = states(&chronicle);
    assert_eq!(kept.first(), Some(&state));
    assert!(kept.last() >= Some(&next), "{kept:?}");
    let last = alone.put(b"2".to_vec()).await;
    let _shown = alone.keep(next).await;
    lines.record(&alone.committees, now).unwrap();
    assert_eq!(alone.then(&chronicle, last).unwrap().unwrap(), b"2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_tells_who_decided_each_epoch() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let _first = alone.put(b"1".to_vec()).await;
    let first = alone.charter.first();
    let vouchers = founding::vouchers(&alone.charter);
    let committee = vouchers.committee().clone();
    let change = Change::new(Epoch::new(1), committee, first.peers().clone()).unwrap();
    alone.replica.renew(Tenure::Next).await.unwrap();
    let change = alone.replica.renewed(&change).unwrap();
    let endorsed = alone.replica.endorse(&change).unwrap();
    let certificate = ChangeCertificate::new(change, vec![endorsed]);
    let epoch = alone.replica.change(certificate).await.unwrap();
    let last = alone.put(b"2".to_vec()).await;
    let _shown = alone.keep(alone.replica.height()).await;
    let now = clock(last, Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    let chronicle = alone.chronicle();
    assert_eq!(chronicle.epochs().unwrap(), [epoch]);
    assert_eq!(alone.then(&chronicle, last).unwrap().unwrap(), b"2");

    // One that starts again goes on after it.
    let _more = alone.put(b"3".to_vec()).await;
    let mut again = alone.lines();
    again.record(&alone.committees, now).unwrap();
    assert_eq!(chronicle.epochs().unwrap(), [epoch]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shard_the_node_adopted_is_recorded_from_its_first_height_on() {
    let alone = Alone::start(MIB);
    let vouchers = founding::vouchers(&alone.charter);
    let adoption = Adoption::new(ShardId::new(7), SHARD, vouchers.clone());
    adoption.keep(alone.dir.path()).unwrap();
    let mut lines = alone.lines();
    lines.record(&alone.committees, UNIX_EPOCH).unwrap();
    let recorded = Chronicle::all(&alone.archive()).unwrap();
    assert!(recorded.is_empty(), "it may not know its space yet");
    let _one = alone.put(b"1".to_vec()).await;
    lines.record(&alone.committees, UNIX_EPOCH).unwrap();
    let told = alone.chronicle().told().unwrap().unwrap();
    assert_eq!(told.vouchers(), &vouchers, "who the node believes");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shard_rests_while_it_applies_nothing() {
    let alone = Alone::start(MIB);
    let mut lines = alone.lines();
    let count = |of: &mut Lines| of.resting(&alone.committees).len();
    assert_eq!(count(&mut lines), 1, "as far as anyone knows");
    assert_eq!(count(&mut lines), 1);
    let _one = alone.put(b"1".to_vec()).await;
    assert_eq!(count(&mut lines), 0, "it applied something");
    let _two = alone.put(b"2".to_vec()).await;
    assert_eq!(count(&mut lines.afresh()), 0, "it remembers");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_that_holds_a_later_change_is_none_to_start_from() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let write = Command::Kv(WriteBatch::new().put("a", "1"));
    let written = alone.replica.propose(write).await.unwrap();
    let Outcome::Committed(at) = written else {
        panic!("{written:?}");
    };
    let _early = alone.keep(Height::ZERO).await;

    // A transaction commits five seconds ahead of the shard's clock.
    let primary = || Primary::new(SpaceId::DEFAULT, "a");
    let mut draft = Draft::new(at);
    draft.put("a", "2");
    let part = draft.into_part(SpaceId::DEFAULT);
    let (id, until) = (TxnId::new(1), Deadline::MAX);
    let prepare = Prepare::alone(id, primary(), until, part).unwrap();
    let ahead = alone.replica.now().after(Duration::from_secs(5));
    let commit = Decision::Commit(Moments::since(Deadline::from_millis(
        ahead.get().div_euclid(1_000_000),
    )));
    let decide = Decide::new(id, primary(), until, commit);
    for command in [Command::Prepare(prepare), Command::Decide(decide)] {
        let _outcome = alone.replica.propose(command).await.unwrap();
    }
    let _late = alone.keep(alone.replica.height()).await;
    let now = clock(alone.replica.now(), Duration::ZERO);
    lines.record(&alone.committees, now).unwrap();
    let chronicle = alone.chronicle();
    let kept = chronicle.states().unwrap().pop().unwrap().time();
    assert!(kept < ahead, "it was kept before that");
    assert_eq!(alone.then(&chronicle, kept).unwrap().unwrap(), b"1");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_of_a_shard_that_is_gone_goes_with_its_last_moment() {
    let alone = Alone::start(64 * MIB);
    let mut lines = alone.lines();
    let first = alone.put(b"1".to_vec()).await;
    lines
        .record(&alone.committees, clock(first, Duration::ZERO))
        .unwrap();
    let state = alone.keep(Height::ZERO).await;
    let last = alone.put(b"2".to_vec()).await;
    lines
        .record(&alone.committees, clock(last, Duration::ZERO))
        .unwrap();
    let chronicle = alone.chronicle();
    let at = clock(last, Duration::from_secs(1));
    Removed::new(SHARD, alone.replica.founded(), at)
        .note(alone.dir.path())
        .unwrap();
    let kept = KEPT + AHEAD;

    // No moment before the state that serves the first one kept is.
    let none = Committees::new();
    let mut later = alone.lines();
    later.record(&none, at).unwrap();
    assert_eq!(chronicle.pages().unwrap().len(), 2, "all of it");
    assert_eq!(alone.then(&chronicle, first).unwrap().unwrap(), b"1");
    let serves = clock(chronicle.states().unwrap()[0].time(), kept);
    later.record(&none, serves).unwrap();
    assert_eq!(states(&chronicle), [state], "it serves the last ones");
    assert_eq!(chronicle.pages().unwrap().len(), 1, "with what came after");
    let over = at + kept;
    lines.record(&alone.committees, over).unwrap();
    assert_eq!(states(&chronicle), [state], "it still runs");
    later
        .record(&none, over - Duration::from_millis(2))
        .unwrap();
    assert_eq!(states(&chronicle), [state], "not before");
    later.record(&none, over).unwrap();
    let left = fs::read_dir(alone.dir.path().join("archive/bft")).unwrap();
    for line in left {
        for kind in fs::read_dir(line.unwrap().path()).unwrap() {
            let kind = kind.unwrap().path();
            assert_eq!(fs::read_dir(&kind).unwrap().count(), 0, "{kind:?}");
        }
    }
    later.record(&none, over).unwrap();
}
