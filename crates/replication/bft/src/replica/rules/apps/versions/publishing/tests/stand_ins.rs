//! The apps that stand in for another one for its pull requests.

use oleaph_data::Format;
use oleaph_shard::Applied;
use oleaph_storage::{Abort, Config, Outcome, WriteBatch};

use super::super::super::super::super::calls::HEIGHT_FUEL;
use super::super::super::super::super::fixture::called;
use super::super::super::super::Apps;
use super::*;

/// How many keys a height erases, of the two batches that it has.
const ERASED: usize = 2 * 1024;

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

/// A machine that shows the pull request `number`.
fn shows(number: u64) -> (Machine, ResistantKey) {
    let secret = SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [3; 32]);
    let public = ResistantKey::new(secret.verifying_key()).unwrap();
    let code = Trigger::PullRequest(Some(number));
    let work = Work::new("ours".to_owned(), code, "a".to_owned()).unwrap();
    (Machine::new(secret, work).unwrap(), public)
}

/// What a machine for pull requests does at the desk.
trait Pulls: Sized {
    /// Where [`BOX`] shows the pull requests of the app.
    fn showing() -> Self;

    /// Brings a token for `right`, and the version `body` that it is of, if it
    /// is of one: what became of the token.
    fn token_for(&mut self, asked: (u64, Right), body: Option<&[u8]>) -> (Settled, Pass);

    /// Has the version `body` of the pull request `number` on its way, with all
    /// its parts.
    fn sends_pull(&mut self, number: u64, body: &[u8]) -> Pass;

    fn puts_pull(&mut self, number: u64, body: &[u8]);

    fn closes(&mut self, number: u64) -> Settled;

    /// The live version of `name`, if it is there.
    fn live_of(&self, name: &str) -> Option<Digest>;

    /// Has `count` keys written where the app `name` keeps its own.
    fn fills(&mut self, name: &str, count: usize);

    /// How many keys there are where the app `name` keeps its own.
    fn kept(&self, name: &str) -> usize;

    fn passes_to(&mut self, now: Time);

    fn stands(&self, name: &str) -> bool;

    fn next(&self) -> Option<Deadline>;
}

impl Pulls for Desk {
    fn showing() -> Self {
        let mut desk = Self::trusting(Trust::keys_only());
        let principal = shows(0).0.principal();
        desk.enrols(BOX, &Publisher::machine(principal, Reach::PullRequests));
        desk
    }

    fn token_for(&mut self, asked: (u64, Right), body: Option<&[u8]>) -> (Settled, Pass) {
        let (number, right) = asked;
        let (machine, public) = shows(number);
        self.nonce += 1;
        let ask = Ask::new(BOX, right, body.map_or(Contents::NONE, contents), 0);
        let token = machine.token(&ask, [self.nonce; 16], seconds(self.now));
        let read = Token::read(&token).unwrap();
        let vouched = read.check_own(&machine.principal(), &public).unwrap();
        let pass = Pass::new(vouched.fingerprint());
        let commission = match body {
            Some(body) => Commission::new(token, Some(public), ask, Manifest::of(body).0),
            None => Commission::bare(token, Some(public), ask),
        };
        let settled = self.brings(&Delivery::Token(Box::new(commission)));
        (settled, pass)
    }

    fn sends_pull(&mut self, number: u64, body: &[u8]) -> Pass {
        let (settled, pass) = self.token_for((number, Right::PullRequest(number)), Some(body));
        assert_eq!(settled, Settled::Delivered);
        for part in Manifest::of(body).1 {
            let part = Delivery::Part(pass, Packed::plain(part));
            assert_eq!(self.brings(&part), Settled::Delivered);
        }
        pass
    }

    fn puts_pull(&mut self, number: u64, body: &[u8]) {
        let pass = self.sends_pull(number, body);
        let placed = self.brings(&Delivery::Version(pass));
        let is_in = matches!(
            placed,
            Settled::Applied(Applied::Data(Outcome::Committed(_)))
        );
        assert!(is_in, "{placed:?}");
    }

    fn closes(&mut self, number: u64) -> Settled {
        self.token_for((number, Right::Closing(number)), None).0
    }

    fn live_of(&self, name: &str) -> Option<Digest> {
        let mut apps = self.ledger.kv().apps();
        apps.find(|(app, _)| app.as_str() == name)
            .map(|(_, kept)| kept.live())
    }

    fn fills(&mut self, name: &str, count: usize) {
        let area = app(name).area();
        let keys = (0..count).map(|at| [area.as_slice(), &at.to_be_bytes()].concat());
        let batch = keys.fold(WriteBatch::new(), |batch, key| {
            batch.put(key, b"v".to_vec())
        });
        let command = Command::Kv(batch).encode().unwrap();
        let ingress = Ingress::new(
            self.now.after(Duration::from_secs(30)),
            Nonce::new([0xee; 16]),
            Principal::of(&caller().verifying_key()),
            command.payload().to_vec(),
        );
        let signed = SignedIngress::sign(&caller(), &whom(), ingress);
        let wrote = self.settles(&Order::Command(signed));
        assert!(matches!(wrote, Settled::Applied(_)), "{wrote:?}");
        assert_eq!(self.kept(name), count);
    }

    fn kept(&self, name: &str) -> usize {
        let area = app(name).area();
        let keys = self
            .ledger
            .kv()
            .range(std::ops::Bound::Included(&area), std::ops::Bound::Unbounded);
        let keys = keys.map(|entry| entry.unwrap().0);
        keys.take_while(|key| key.starts_with(&area)).count()
    }

    fn passes_to(&mut self, now: Time) {
        self.now = now;
        assert_eq!(self.settles(&Order::Tick), Settled::Ticked);
    }

    fn stands(&self, name: &str) -> bool {
        self.ledger.apps().publishing().stand_ins.has(&app(name))
    }

    fn next(&self) -> Option<Deadline> {
        self.ledger.errand(&committee())
    }
}

#[test]
fn a_pull_request_has_an_app_of_its_own_until_it_is_closed() {
    let mut desk = Desk::showing();
    desk.fills("shop-pr-7", ERASED + 1);
    desk.fills("shop-pr-8", 1);
    assert_eq!(desk.next(), None);
    desk.puts_pull(7, b"two");
    let ends = desk.now.after(AppName::STANDS).moment();
    assert_eq!(desk.next(), Some(ends));
    assert_eq!(desk.live_of("shop-pr-7"), Some(Digest::component(b"two")));
    assert_eq!((desk.live(), desk.turn()), (Digest::component(b"one"), 1));
    // Whatever changed, the next one comes.
    desk.puts_pull(7, b"three");
    let three = Some(Digest::component(b"three"));
    assert_eq!(desk.live_of("shop-pr-7"), three);

    // It goes at once, and all it kept over the next heights.
    let late = desk.sends_pull(7, b"four");
    assert_eq!(desk.closes(7), Settled::Delivered);
    assert_eq!(desk.live_of("shop-pr-7"), None);
    assert!(desk.kept("shop-pr-7") > 0 && desk.stands("shop-pr-7"));
    refused(&desk.brings(&Delivery::Version(late)), "no pass");
    let own = Install::App {
        app: app("shop-pr-7"),
        body: b"own".to_vec(),
    };
    while desk.next() == Some(Deadline::ZERO) {
        refused(&desk.asks(own.clone()), "pull request");
    }
    assert_eq!((desk.kept("shop-pr-7"), desk.next()), (0, None));
    assert!(!desk.stands("shop-pr-7"));
    assert_eq!(desk.kept("shop-pr-8"), 1, "another's");
    let _own = desk.asks(own);
    assert_eq!(desk.live_of("shop-pr-7"), Some(Digest::component(b"own")));
    let (taken, _) = desk.token_for((7, Right::PullRequest(7)), Some(b"two"));
    refused(&taken, "another app");
    // To close it says nothing to the app that has the name now.
    assert_eq!(desk.closes(7), Settled::Delivered);
    assert_eq!(desk.live_of("shop-pr-7"), Some(Digest::component(b"own")));
    assert_eq!(desk.next(), None);
}

/// What becomes of `config` said to the setup of the app `name`.
fn tells(desk: &mut Desk, name: &str, config: &str) {
    let config = Config::new(config.as_bytes()).unwrap();
    let app = app(name);
    let told = desk.asks(Install::Config { app, config });
    assert!(matches!(told, Settled::Applied(_)), "{told:?}");
}

/// What the setup of the app `name` kept of its config.
fn heard(desk: &Desk, name: &str) -> Option<Vec<u8>> {
    let key = [app(name).area(), b"config".to_vec()].concat();
    desk.ledger.kv().get(&key).unwrap().map(Into::into)
}

//= docs/apps.md#set-an-app-up-once
//# is set up with the config of the app itself.
#[test]
fn it_is_set_up_with_the_config_of_the_app_itself() {
    let mut desk = Desk::showing();
    tells(&mut desk, "shop", "yen");
    tells(&mut desk, "shop-pr-7", "of another time");
    desk.puts_pull(7, b"two");
    assert_eq!(heard(&desk, "shop-pr-7"), Some(b"yen".to_vec()));
    assert_eq!(heard(&desk, "shop"), None, "that was there before");

    // It is told once: the next version is not set up.
    tells(&mut desk, "shop", "euro");
    desk.puts_pull(7, b"three");
    assert_eq!(heard(&desk, "shop-pr-7"), Some(b"yen".to_vec()));
    let told = desk.ledger.kv().configs();
    let told: Vec<_> = told
        .map(|(app, told)| (app.as_str(), told.bytes()))
        .collect();
    let both: [(&str, &[u8]); 2] = [("shop", b"euro"), ("shop-pr-7", b"yen")];
    assert_eq!(told, both);
}

#[test]
fn an_app_in_its_own_right_that_a_job_installs_keeps_its_config() {
    let mut desk = Desk::trusting(Trust::keys_only().with(Callers::AnyAlgorithm));
    let _gone = desk.asks(Install::Removal(shop()));
    desk.enrols(CI, &jobs(Grant::Live(main())));
    for member in 1..=3 {
        assert_eq!(desk.sees(member, "k", modulus()), Settled::Seen);
    }
    tells(&mut desk, "shop", "yen");
    let pass = desk.sends("a", (Right::Live, 0), b"two");
    let _placed = desk.brings(&Delivery::Version(pass));
    assert_eq!(desk.live(), Digest::component(b"two"));
    let mut told = desk.ledger.kv().configs();
    assert_eq!(told.next().map(|(_, told)| told.bytes()), Some(&b"yen"[..]));
}

#[test]
fn one_whose_setup_fails_is_as_if_it_never_came() {
    let mut desk = Desk::showing();
    tells(&mut desk, "shop", "fails");
    let pass = desk.sends_pull(7, b"two");
    let failed = Abort::Unstarted(b"told to fail".to_vec());
    let failed = Settled::Applied(Applied::Data(Outcome::Aborted(failed)));
    // Each member that is asked says the same.
    for _ in 0..2 {
        assert_eq!(desk.brings(&Delivery::Version(pass)), failed);
        let there = (desk.live_of("shop-pr-7"), desk.stands("shop-pr-7"));
        assert_eq!(there, (None, false));
        assert_eq!(desk.ledger.kv().configs().count(), 1, "the app's own");
    }
    tells(&mut desk, "shop", "yen");
    let placed = desk.brings(&Delivery::Version(pass));
    let is_in = matches!(
        placed,
        Settled::Applied(Applied::Data(Outcome::Committed(_)))
    );
    assert!(is_in, "{placed:?}");
    assert_eq!(heard(&desk, "shop-pr-7"), Some(b"yen".to_vec()));
    refused(
        &desk.brings(&Delivery::Version(pass)),
        "runs the version already",
    );
}

#[test]
fn a_version_waits_for_a_height_with_fuel_left() {
    let mut desk = Desk::showing();
    let pass = desk.sends_pull(7, b"two");
    let call = called("hear", &HEIGHT_FUEL.to_string()).encode().unwrap();
    let ingress = Ingress::new(
        desk.now.after(Duration::from_secs(30)),
        Nonce::new([0xef; 16]),
        Principal::of(&caller().verifying_key()),
        call.payload().to_vec(),
    );
    let burns = Order::Command(SignedIngress::sign(&caller(), &whom(), ingress));
    let version = Order::Deliver(Delivery::Version(pass).encode().unwrap());
    let tick = Tick::at(desk.now, vec![burns.encode(), version.encode()]);
    let settled = desk.ledger.apply(&tick, &vouchers());
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    assert_eq!(settled.last(), Some(&crowded), "{settled:?}");
    assert_eq!(
        (desk.live_of("shop-pr-7"), desk.stands("shop-pr-7")),
        (None, false)
    );
    let placed = desk.brings(&Delivery::Version(pass));
    assert!(matches!(placed, Settled::Applied(_)), "{placed:?}");
    assert!(desk.live_of("shop-pr-7").is_some());
}

#[test]
fn one_that_nobody_closes_goes_in_time() {
    let mut desk = Desk::showing();
    desk.puts_pull(7, b"two");
    let begun = desk.now;
    desk.now = begun.after(Duration::from_secs(60));
    desk.puts_pull(7, b"three");
    let ends = desk.now.after(AppName::STANDS);
    desk.passes_to(Time::new(ends.get() - 1));
    assert!(desk.live_of("shop-pr-7").is_some());
    desk.passes_to(ends);
    assert_eq!((desk.live_of("shop-pr-7"), desk.next()), (None, None));
    assert!(!desk.stands("shop-pr-7"));
}

#[test]
fn one_goes_though_the_app_that_it_stands_in_for_went_first() {
    let mut desk = Desk::showing();
    desk.fills("shop-pr-7", ERASED + 1);
    desk.puts_pull(7, b"two");
    let ends = desk.now.after(AppName::STANDS);
    let _gone = desk.asks(Install::Removal(shop()));
    assert_eq!(desk.live_of("shop"), None);
    // No other app is left. Still it runs no more while what it kept goes.
    desk.passes_to(ends);
    assert_eq!(desk.live_of("shop-pr-7"), None);
    assert!(desk.kept("shop-pr-7") > 0, "over more than one height");
    while desk.next().is_some() {
        desk.passes_to(ends);
    }
    assert_eq!(desk.kept("shop-pr-7"), 0);
}

#[test]
fn one_that_a_controller_uninstalls_goes_with_what_it_kept() {
    let mut desk = Desk::showing();
    desk.fills("shop-pr-7", 3);
    desk.puts_pull(7, b"two");
    for install in [
        Install::Trial {
            app: app("shop-pr-7"),
            body: b"own".to_vec(),
        },
        Install::Leaving {
            app: app("shop-pr-7"),
            body: b"own".to_vec(),
            format: Format::FIRST,
        },
        Install::Switch {
            app: app("shop-pr-7"),
            digest: Digest::component(b"two"),
        },
        Install::Approval {
            app: app("shop-pr-7"),
            digest: Digest::component(b"two"),
            turn: 1,
        },
    ] {
        refused(&desk.asks(install), "pull request");
    }
    let _gone = desk.asks(Install::Removal(app("shop-pr-7")));
    assert_eq!((desk.kept("shop-pr-7"), desk.next()), (0, None));
}

//= docs/apps.md#show-a-pull-request
//# In a `bft` space it gets it as soon as all that one kept is erased.
#[test]
fn none_comes_back_before_all_that_it_kept_went() {
    let mut desk = Desk::showing();
    desk.fills("shop-pr-7", 4 * ERASED);
    desk.puts_pull(7, b"two");
    assert_eq!(desk.closes(7), Settled::Delivered);
    let (early, _) = desk.token_for((7, Right::PullRequest(7)), Some(b"three"));
    refused(&early, "being removed");
    while desk.next().is_some() {
        desk.passes_to(desk.now);
    }
    desk.puts_pull(7, b"three");
    assert_eq!(desk.kept("shop-pr-7"), 0);
}

#[test]
fn an_app_has_so_many_at_once() {
    let mut desk = Desk::showing();
    let most = u64::try_from(AppName::STAND_INS).unwrap();
    for number in 1..=most {
        desk.puts_pull(number, b"two");
    }
    let (full, _) = desk.token_for((11, Right::PullRequest(11)), Some(b"two"));
    refused(&full, "has 10");
    desk.puts_pull(1, b"three");
    assert_eq!(desk.closes(2), Settled::Delivered);
    desk.puts_pull(11, b"two");
}

#[test]
fn there_is_room_beside_those_that_went_and_those_of_other_apps() {
    let now = Time::new(START * SECOND);
    let ends = now.after(AppName::STANDS);
    let before = Time::new(ends.get() - 1);
    let fills = |of: &str| {
        let names = (1..=AppName::STAND_INS).map(|number| app(&format!("{of}-pr-{number}")));
        let mut stand_ins = StandIns::new();
        names.for_each(|name| stand_ins.put(name, now));
        stand_ins
    };
    let room = |of: &str, name: &str, is_there: bool, at| {
        let room = fills(of).room((&shop(), &app(name)), |_| is_there, at);
        room.map_err(|why| why.to_string().contains("being removed"))
    };
    assert_eq!(room("shop", "shop-pr-1", true, before), Ok(()));
    assert_eq!(room("shop", "shop-pr-1", true, ends), Err(true));
    assert_eq!(room("shop", "shop-pr-1", false, before), Err(true));
    assert_eq!(room("shop", "shop-pr-99", false, before), Err(false));
    assert_eq!(room("shop", "shop-pr-99", false, ends), Ok(()));
    assert_eq!(room("cafe", "shop-pr-99", false, before), Ok(()));
}

#[test]
fn a_token_closes_or_brings_and_not_both() {
    let mut desk = Desk::showing();
    desk.puts_pull(7, b"two");
    let (both, _) = desk.token_for((7, Right::Closing(7)), Some(b"two"));
    refused(&both, "something else");
    let (neither, _) = desk.token_for((7, Right::PullRequest(7)), None);
    refused(&neither, "something else");
    let (another, _) = desk.token_for((7, Right::Closing(8)), None);
    refused(&another, "pull request");
    assert!(desk.live_of("shop-pr-7").is_some());
}

/// What the shard keeps for its apps, after `does` to one that has two for pull
/// requests.
fn after(does: impl FnOnce(&mut Desk)) -> Apps {
    let mut desk = Desk::showing();
    desk.puts_pull(7, b"two");
    desk.puts_pull(8, b"two");
    does(&mut desk);
    desk.ledger.apps().clone()
}

/// Shards of a space may stand apart for a while. What an app in its own right
/// keeps on either is not erased once their keys come together.
#[test]
fn one_that_is_an_app_in_its_own_right_on_either_shard_stays() {
    let whole = after(|_| {});
    let owned = after(|desk| {
        assert_eq!(desk.closes(7), Settled::Delivered);
        let _own = desk.asks(Install::App {
            app: app("shop-pr-7"),
            body: b"own".to_vec(),
        });
    });
    let closed = after(|desk| {
        desk.now = desk.now.after(Duration::from_secs(1));
        assert_eq!(desk.closes(7), Settled::Delivered);
        desk.puts_pull(8, b"three");
    });
    let left = |mut one: Apps, other: &Apps| {
        one.join(other);
        let stand_ins = &one.publishing().stand_ins;
        ["shop-pr-7", "shop-pr-8"].map(|name| stand_ins.has(&app(name)))
    };
    assert_eq!(left(whole.clone(), &owned), [false, true]);
    assert_eq!(left(owned, &whole), [false, true]);
    assert_eq!(left(whole.clone(), &closed), [true, true]);
    assert_eq!(left(closed.clone(), &whole), [true, true]);
    let mut joined = whole.clone();
    joined.join(&closed);
    let mut other = closed;
    other.join(&whole);
    let of = |apps: &Apps| apps.publishing().stand_ins.clone();
    assert_eq!(of(&joined), of(&other), "the later end of each");
    assert_ne!(of(&joined), of(&whole));
}

#[test]
fn stand_ins_read_back() {
    let apps = after(|_| {});
    let publishing = apps.publishing();
    let mut bytes = Vec::new();
    publishing.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Publishing::decode(&mut reader).as_ref(), Ok(publishing));
}
