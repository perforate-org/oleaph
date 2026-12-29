#![expect(
    clippy::arithmetic_side_effects,
    reason = "the times and counts of the tests are small"
)]

use std::sync::LazyLock;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_changes::Entry;
use oleaph_crypto::{Algorithm, Principal, ResistantKey, SigningKey, Trust};
use oleaph_jobs::{Ask, Contents, Grant, Machine, Service, Source, Trigger, Work};
use oleaph_shard::ShardState;
use oleaph_storage::{Edition, Editions, Packed};

use super::super::super::super::fixture::{controlled, interpreting, prepared, shop};
use super::*;
use crate::committee::{Domain, Endorsement};
use crate::fixture::{DOMAIN, Tick, caller, client, committee, key, vouchers, whom};
use crate::order::{Ingress, Nonce, Order, SignedIngress};
use crate::replica::DRIFT;
use crate::replica::ledger::{Ledger, Settled};

use super::sightings::{FRESH, MOST};

mod chronicle;
mod formats;
mod stand_ins;

/// When the tests begin, in seconds since 1970.
const START: u64 = 1_800_000_000;
/// For how long their tokens hold, in seconds.
const HOLDS: u64 = 300;

const CI: PublisherId = PublisherId::new([1; 16]);
const BOX: PublisherId = PublisherId::new([2; 16]);

static PAIR: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

fn modulus() -> Vec<u8> {
    let der = PAIR.public_key().as_ref();
    let rest = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
    rest.last_chunk::<256>().unwrap().to_vec()
}

fn service_key(id: &str, modulus: Vec<u8>) -> ServiceKey {
    ServiceKey::new(id.to_owned(), modulus).unwrap()
}

/// The jobs for pushes to the main branch of a repository.
fn jobs(grant: Grant) -> Publisher {
    let workflow = ".github/workflows/deploy.yml".to_owned();
    Publisher::new(Issuer::github(), 74, 65, workflow, grant).unwrap()
}

fn main() -> Source {
    Source::Branch("main".to_owned())
}

/// What `publisher` asks for with `right` after `turn` changes: `body`.
fn ask(publisher: PublisherId, (right, turn): (Right, u64), body: &[u8]) -> Ask {
    Ask::new(publisher, right, contents(body), turn)
}

/// What there is to ask for in the version `body`.
fn contents(body: &[u8]) -> Contents {
    let body = Digest::component(body).bytes().try_into().unwrap();
    Contents::new(body, [7; 32])
}

/// The token of a job that `id` tells from others, for a push to the main
/// branch, for `ask`: from `at` on, in seconds since 1970.
fn token(id: &str, ask: &Ask, at: u64) -> String {
    let header = r#"{"alg":"RS256","kid":"k"}"#;
    let claims = format!(
        r#"{{"jti":"{id}","aud":"{}","iss":"{}","ref":"refs/heads/main","ref_type":"branch",
        "event_name":"push","sha":"a","run_id":"9","actor_id":"1","repository":"octo/shop",
        "repository_id":"74","repository_owner_id":"65",
        "workflow_ref":"octo/shop/.github/workflows/deploy.yml@refs/heads/main",
        "nbf":{at},"iat":{at},"exp":{}}}"#,
        ask.audience(),
        Issuer::github().url(),
        at + HOLDS,
    );
    let [header, claims] = [header, &claims].map(|part| URL_SAFE_NO_PAD.encode(part));
    let message = format!("{header}.{claims}");
    let mut signature = vec![0; PAIR.public_modulus_len()];
    let random = SystemRandom::new();
    PAIR.sign(
        &RSA_PKCS1_SHA256,
        &random,
        message.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
}

fn pass(token: &str) -> Pass {
    // The tests' own tokens read.
    let token = Token::read(token).unwrap();
    let vouched = token.check(&Issuer::github(), &service_key("k", modulus()));
    Pass::new(vouched.unwrap().fingerprint())
}

fn brings(token: &str, ask: &Ask, body: &[u8]) -> Delivery {
    let manifest = Manifest::of(body).0;
    Delivery::Token(Box::new(Commission::new(
        token.to_owned(),
        None,
        ask.clone(),
        manifest,
    )))
}

/// A ledger at a time, whose controller is the tests' client.
struct Desk {
    ledger: Ledger,
    now: Time,
    nonce: u8,
}

impl Desk {
    /// With the first version of the app, `one`, and no publisher.
    fn trusting(trust: Trust) -> Self {
        Self::of(Ledger::new(ShardState::default()).trust(trust))
    }

    /// With the same on `ledger`, whose keys are no app's yet.
    fn of(ledger: Ledger) -> Self {
        let ledger = controlled(ledger);
        let mut desk = Self {
            ledger,
            now: Time::new(START * SECOND),
            nonce: 0,
        };
        let applied = desk.asks(Install::App {
            app: shop(),
            body: b"one".to_vec(),
        });
        assert!(matches!(applied, Settled::Applied(_)), "{applied:?}");
        desk
    }

    /// The same, where [`CI`] puts candidates, whose service's key three
    /// members saw.
    fn new() -> Self {
        let mut desk = Self::trusting(Trust::keys_only());
        desk.enrols(CI, &jobs(Grant::Candidates(main())));
        for member in 1..=3 {
            assert_eq!(desk.sees(member, "k", modulus()), Settled::Seen);
        }
        desk
    }

    fn settles(&mut self, order: &Order) -> Settled {
        let tick = Tick::at(self.now, vec![order.encode()]);
        self.ledger.apply(&tick, &vouchers()).pop().unwrap()
    }

    fn signs(&mut self, by: &SigningKey, install: Install) -> Settled {
        self.nonce += 1;
        let command = Command::Install(install).encode().unwrap();
        let sender = Principal::of(&by.verifying_key());
        let expiry = self.now.after(Duration::from_secs(30));
        let nonce = Nonce::new([self.nonce; 16]);
        let ingress = Ingress::new(expiry, nonce, sender, command.payload().to_vec());
        self.settles(&Order::Command(SignedIngress::sign(by, &whom(), ingress)))
    }

    /// What becomes of what its controller asks.
    fn asks(&mut self, install: Install) -> Settled {
        self.signs(&caller(), install)
    }

    fn enrolment(id: PublisherId, publisher: &Publisher) -> Install {
        Install::Enrolment {
            app: shop(),
            publisher: *id.as_bytes(),
            bucket: Some("site".parse().unwrap()),
            line: publisher.to_string().into(),
        }
    }

    fn enrols(&mut self, id: PublisherId, publisher: &Publisher) {
        let settled = self.asks(Self::enrolment(id, publisher));
        assert!(matches!(settled, Settled::Applied(_)), "{settled:?}");
    }

    /// What becomes of the word of `member` that it sees a key now.
    fn sees(&mut self, member: u64, id: &str, modulus: Vec<u8>) -> Settled {
        let sighting = Sighting::new(Issuer::github(), service_key(id, modulus), self.now);
        self.says(member, &sighting.encode())
    }

    fn says(&mut self, member: u64, sighting: &[u8]) -> Settled {
        let signature = key(member).sign(&Sighting::statement(sighting, DOMAIN));
        let by = Endorsement::new(NodeId::new(member), signature);
        self.settles(&Order::Seen(sighting.to_vec(), by))
    }

    fn brings(&mut self, delivery: &Delivery) -> Settled {
        let would = self
            .ledger
            .apps()
            .awaits(delivery, (&committee(), self.now));
        let settled = self.settles(&Order::Deliver(delivery.encode().unwrap()));
        if let Err(why) = would {
            assert_eq!(settled, Settled::Disallowed(why), "as it was told");
        }
        settled
    }

    /// Brings a token for `body`, and all its parts.
    fn sends(&mut self, id: &str, asked: (Right, u64), body: &[u8]) -> Pass {
        let ask = ask(CI, asked, body);
        let token = token(id, &ask, seconds(self.now));
        let pass = pass(&token);
        assert_eq!(self.brings(&brings(&token, &ask, body)), Settled::Delivered);
        for part in Manifest::of(body).1 {
            let part = Delivery::Part(pass, Packed::plain(part));
            assert_eq!(self.brings(&part), Settled::Delivered);
        }
        pass
    }

    fn editions(&self) -> Option<Editions> {
        let mut apps = self.ledger.kv().apps();
        apps.find(|(app, _)| **app == shop())
            .map(|(_, kept)| kept.clone())
    }

    fn live(&self) -> Digest {
        self.editions().unwrap().live()
    }

    fn turn(&self) -> u64 {
        self.ledger.apps().publishing().turn(&shop())
    }

    fn approval(body: &[u8], turn: u64) -> Install {
        Install::Approval {
            app: shop(),
            digest: Digest::component(body),
            turn,
        }
    }
}

/// That `settled` is a refusal for a reason that says `word`.
#[track_caller]
fn refused(settled: &Settled, word: &str) {
    let Settled::Disallowed(why) = settled else {
        panic!("{settled:?}, not {word}");
    };
    assert!(why.to_string().contains(word), "{why}, not {word}");
}

//= docs/apps.md#show-a-pull-request
//# its version waits until a controller makes it live, which signs for exactly that version.
#[test]
fn a_job_puts_a_candidate_that_a_controller_makes_live() {
    let mut desk = Desk::new();
    assert_eq!(desk.turn(), 1, "the first version");
    let bucket = desk.ledger.apps().publishing().publishers()[&CI].bucket();
    assert_eq!(bucket, Some(&"site".parse().unwrap()));
    let ask = ask(CI, (Right::Candidate, 1), b"two");
    let token = token("a", &ask, START);
    let pass = pass(&token);
    assert_eq!(desk.ledger.apps().lacked_for(pass), None);
    assert_eq!(
        desk.brings(&brings(&token, &ask, b"two")),
        Settled::Delivered
    );
    let two = Digest::component(b"two");
    let lacked = desk.ledger.apps().lacked_for(pass).unwrap();
    assert_eq!(lacked.len(), 1);
    refused(&desk.brings(&Delivery::Version(pass)), &two.hex());
    let other = Delivery::Part(pass, Packed::plain(b"other"));
    refused(&desk.brings(&other), "no such part");
    let part = Delivery::Part(pass, Packed::plain(b"two"));
    assert_eq!(desk.brings(&part), Settled::Delivered);
    assert_eq!(desk.ledger.apps().lacked_for(pass), Some(Vec::new()));
    let placed = desk.brings(&Delivery::Version(pass));
    assert!(matches!(placed, Settled::Applied(_)), "{placed:?}");
    assert_eq!(desk.live(), Digest::component(b"one"), "to be tried");
    assert!(desk.editions().unwrap().all().any(|kept| kept == two));
    assert_eq!(desk.turn(), 1);
    refused(&desk.brings(&Delivery::Version(pass)), "no pass");

    refused(&desk.asks(Desk::approval(b"two", 0)), "changed 1 times");
    let _live = desk.asks(Desk::approval(b"two", 1));
    assert_eq!((desk.live(), desk.turn()), (two, 2));
    refused(&desk.asks(Desk::approval(b"one", 1)), "changed 2 times");
}

/// The shards of a space may count apart, as when a controller's install broke
/// off: what it approves next has them count alike again.
#[test]
fn an_approval_brings_a_shard_that_missed_changes_up_to_date() {
    let mut desk = Desk::new();
    let one = Digest::component(b"one");
    let _live = desk.asks(Desk::approval(b"one", 4));
    assert_eq!((desk.live(), desk.turn()), (one, 5), "the same version");
    let unkept = desk.asks(Desk::approval(b"two", 9));
    assert!(!matches!(unkept, Settled::Disallowed(_)), "{unkept:?}");
    assert_eq!((desk.live(), desk.turn()), (one, 5), "there is no such one");
}

#[test]
fn a_version_is_made_ready_before_it_is_put_in_place() {
    interpreting();
    let mut desk = Desk::new();
    let body = b"ready by a job";
    let _pass = desk.sends("a", (Right::Candidate, 1), body);
    desk.ledger.apps().bodies.wait();
    assert!(prepared(body));
}

#[test]
fn only_a_controller_approves_and_registers() {
    let mut desk = Desk::new();
    let before = desk.ledger.apps().publishing().clone();
    for install in [
        Desk::enrolment(BOX, &jobs(Grant::Candidates(main()))),
        Install::Dismissal(*CI.as_bytes()),
        Desk::approval(b"one", 1),
    ] {
        let settled = desk.signs(&client(5), install);
        refused(&settled, "only a controller");
    }
    assert_eq!(*desk.ledger.apps().publishing(), before);
}

//= docs/apps.md#show-a-pull-request
//# reads the service's keys from the service
#[test]
fn a_key_counts_once_a_quorum_saw_it_lately() {
    let mut desk = Desk::trusting(Trust::keys_only());
    assert_eq!(desk.ledger.apps().publishing().issuers(), []);
    refused(&desk.sees(1, "k", modulus()), "no publisher");
    desk.enrols(CI, &jobs(Grant::Candidates(main())));
    desk.enrols(BOX, &jobs(Grant::Candidates(main())));
    let github = Issuer::github();
    assert_eq!(
        desk.ledger.apps().publishing().issuers(),
        std::slice::from_ref(&github)
    );
    let ask = ask(CI, (Right::Candidate, 1), b"two");
    let commission = brings(&token("a", &ask, START), &ask, b"two");
    let mut false_one = modulus();
    *false_one.last_mut().unwrap() ^= 2;
    for (member, modulus) in [(1, modulus()), (2, modulus()), (3, false_one)] {
        assert_eq!(desk.sees(member, "k", modulus), Settled::Seen);
        refused(&desk.brings(&commission), "too few");
    }
    let seen = service_key("k", modulus());
    let last = |on: &Desk, member| {
        on.ledger
            .apps()
            .publishing()
            .last_seen(NodeId::new(member), &github, &seen)
    };
    assert_eq!(last(&desk, 1), Some(desk.now));
    assert_eq!(last(&desk, 3), None, "another key");
    assert_eq!(last(&desk, 4), None);
    assert_eq!(desk.sees(4, "other", modulus()), Settled::Seen);
    refused(&desk.brings(&commission), "too few");
    assert_eq!(desk.sees(4, "k", modulus()), Settled::Seen);
    assert_eq!(desk.brings(&commission), Settled::Delivered);

    // Two of the three say so again later: the third's word fades first.
    let late = desk.now.after(FRESH);
    desk.now = Time::new(late.get() - 1);
    assert!(last(&desk, 1).is_some());
    let asked = self::ask(CI, (Right::Candidate, 1), b"three");
    let at = seconds(desk.now);
    let second = brings(&token("b", &asked, at), &asked, b"three");
    for member in [1, 2] {
        assert_eq!(desk.sees(member, "k", modulus()), Settled::Seen);
    }
    assert_eq!(desk.brings(&second), Settled::Delivered);
    let third = brings(&token("c", &asked, at), &asked, b"three");
    desk.now = late;
    refused(&desk.brings(&third), "too few");
    assert_eq!(last(&desk, 4), None);
}

#[test]
fn a_member_speaks_for_itself_and_for_now() {
    let mut desk = Desk::new();
    let sighting = |at| Sighting::new(Issuer::github(), service_key("n", modulus()), at).encode();
    let bytes = sighting(desk.now);
    let earlier = sighting(Time::new(desk.now.get() - 1));
    let other_domain = Domain::new([9; 32]);
    for (signer, signed, domain) in [
        (2, &bytes, DOMAIN),
        (1, &earlier, DOMAIN),
        (1, &bytes, other_domain),
    ] {
        let signature = key(signer).sign(&Sighting::statement(signed, domain));
        let forged = Endorsement::new(NodeId::new(1), signature);
        let settled = desk.settles(&Order::Seen(bytes.clone(), forged));
        assert!(matches!(settled, Settled::Refused(_)), "{settled:?}");
    }
    assert_eq!(desk.says(1, &bytes), Settled::Seen);
    refused(&desk.says(1, &bytes), "already");
    let ahead = desk.now.after(DRIFT);
    refused(
        &desk.says(1, &sighting(Time::new(ahead.get() + 1))),
        "another time",
    );
    assert_eq!(desk.says(2, &sighting(ahead)), Settled::Seen);
    let key = service_key("n", modulus());
    let last = desk
        .ledger
        .apps()
        .publishing()
        .last_seen(NodeId::new(2), &Issuer::github(), &key);
    assert_eq!(last, Some(desk.now), "no later than now");
    let old = Time::new(desk.now.get() - 86_400 * SECOND);
    refused(&desk.says(3, &sighting(old)), "another time");
    assert_eq!(
        desk.says(3, &sighting(Time::new(old.get() + 1))),
        Settled::Seen
    );
    refused(&desk.says(3, b"garbage"), "not a key");
    refused(
        &desk.says(3, &[sighting(desk.now), vec![0]].concat()),
        "not a key",
    );
    let elsewhere = Issuer::new("https://gitlab.example", Service::GitLab).unwrap();
    let elsewhere = Sighting::new(elsewhere, key, desk.now).encode();
    refused(&desk.says(3, &elsewhere), "no publisher");
}

#[test]
fn a_member_names_only_so_many_keys() {
    let mut sightings = Sightings::new();
    let now = Time::new(START * SECOND);
    let member = NodeId::new(1);
    let take = |on: &mut Sightings, id: usize, at| {
        let key = service_key(&id.to_string(), vec![0xc1; 256]);
        on.take(member, Sighting::new(Issuer::github(), key, at), at)
    };
    for id in 0..MOST {
        assert_eq!(take(&mut sightings, id, now), Ok(()));
    }
    let refusal = take(&mut sightings, MOST, now).unwrap_err().to_string();
    assert!(refusal.contains("64"), "{refusal}");
    let later = now.after(Duration::from_secs(1));
    assert_eq!(take(&mut sightings, 0, later), Ok(()), "one it named");
    sightings.keep_while(now.after(FRESH), |_| true);
    assert_eq!(take(&mut sightings, MOST, later), Ok(()));
    sightings.keep_while(later, |url| url != Issuer::github().url());
    assert_eq!(sightings, Sightings::new());
}

#[test]
fn a_token_is_for_what_it_says_and_once() {
    let mut desk = Desk::new();
    let asked = ask(CI, (Right::Candidate, 1), b"two");
    let signed = token("a", &asked, START);
    let mut fails = |delivery: &Delivery, word| refused(&desk.brings(delivery), word);
    let other = ask(CI, (Right::Candidate, 1), b"other");
    fails(&brings(&signed, &other, b"other"), "something else");
    fails(&brings(&signed, &asked, b"other"), "something else");
    let later = ask(CI, (Right::Candidate, 2), b"two");
    fails(&brings(&signed, &later, b"two"), "something else");
    let stranger = ask(BOX, (Right::Candidate, 1), b"two");
    fails(&brings(&signed, &stranger, b"two"), "no such publisher");
    let live = ask(CI, (Right::Live, 1), b"two");
    fails(
        &brings(&token("a", &live, START), &live, b"two"),
        "no right",
    );
    let pull = ask(CI, (Right::PullRequest(7), 1), b"two");
    fails(
        &brings(&token("a", &pull, START), &pull, b"two"),
        "no right",
    );
    fails(&brings("a.b", &asked, b"two"), "");
    for at in [START - HOLDS, START + 1] {
        fails(&brings(&token("a", &asked, at), &asked, b"two"), "hold now");
    }
    let good = brings(&signed, &asked, b"two");
    assert_eq!(desk.brings(&good), Settled::Delivered);
    refused(&desk.brings(&good), "before");
    let until = Time::new((START + HOLDS) * SECOND);
    for (now, kept) in [(Time::new(until.get() - 1), 1), (until, 0)] {
        desk.now = now;
        assert_eq!(desk.settles(&Order::Tick), Settled::Ticked);
        assert_eq!(desk.ledger.apps().publishing().taken.len(), kept);
    }
    assert_eq!(
        desk.settles(&Order::Deliver(b"garbage".to_vec())),
        Settled::Garbled
    );
}

#[test]
fn only_so_many_versions_are_on_their_way() {
    let mut desk = Desk::new();
    let asked = ask(CI, (Right::Candidate, 1), b"two");
    let mut bring = |id: usize| {
        let signed = token(&id.to_string(), &asked, seconds(desk.now));
        desk.brings(&brings(&signed, &asked, b"two"))
    };
    for id in 0..MOST_PASSES {
        assert_eq!(bring(id), Settled::Delivered);
    }
    refused(&bring(MOST_PASSES), "16 versions");
}

#[test]
fn a_pass_holds_for_a_while_and_with_its_publisher() {
    let mut desk = Desk::new();
    let pass = desk.sends("a", (Right::Candidate, 1), b"two");
    let begun = desk.now;
    desk.now = Time::new(begun.after(LIFE).get() - 1);
    assert_eq!(desk.settles(&Order::Tick), Settled::Ticked);
    assert!(desk.ledger.apps().lacked_for(pass).is_some());
    desk.now = begun.after(LIFE);
    refused(&desk.brings(&Delivery::Version(pass)), "no pass");

    let kept = desk.sends("b", (Right::Candidate, 1), b"two");
    refused(
        &desk.asks(Install::Dismissal(*BOX.as_bytes())),
        "no such publisher",
    );
    desk.enrols(BOX, &jobs(Grant::Candidates(main())));
    let _other = desk.asks(Install::Dismissal(*BOX.as_bytes()));
    assert!(desk.ledger.apps().lacked_for(kept).is_some(), "not its own");
    let _gone = desk.asks(Install::Dismissal(*CI.as_bytes()));
    refused(&desk.brings(&Delivery::Version(kept)), "no pass");
    assert_eq!(desk.ledger.apps().publishing().issuers(), []);
}

//= docs/apps.md#show-a-pull-request
//# A quantum computer could forge the signature of such a service, so `live` is for
#[test]
fn a_shard_registers_only_whom_it_can_take_at_their_word() {
    let mut desk = Desk::new();
    let releases = jobs(Grant::Live(main()));
    let mut fails = |install, word| refused(&desk.asks(install), word);
    fails(Desk::enrolment(BOX, &releases), "quantum");
    let candidate = jobs(Grant::Candidates(main()));
    fails(Desk::enrolment(CI, &candidate), "another");
    let nobody = Install::Enrolment {
        app: shop(),
        publisher: [2; 16],
        bucket: None,
        line: "nobody".into(),
    };
    fails(nobody, "");
    desk.enrols(BOX, &jobs(Grant::PullRequests));

    let mut trusting = Desk::trusting(Trust::keys_only().with(Callers::AnyAlgorithm));
    trusting.enrols(CI, &releases);
}

#[test]
fn a_shard_has_only_so_many_publishers() {
    let mut publishing = Publishing::new();
    let enrolled = Enrolled {
        app: shop(),
        bucket: None,
        publisher: jobs(Grant::Candidates(main())),
    };
    let mut enrol = |number: usize| {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&number.to_be_bytes());
        let id = PublisherId::new(id);
        publishing.enrol(id, enrolled.clone(), Callers::PostQuantum)
    };
    for number in 0..MOST_PUBLISHERS {
        assert_eq!(enrol(number), Ok(()));
    }
    let refusal = enrol(MOST_PUBLISHERS).unwrap_err().to_string();
    assert!(refusal.contains("256"), "{refusal}");
}

#[test]
fn a_machine_makes_a_version_live_with_its_own_key() {
    let mut desk = Desk::new();
    let secret = SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [3; 32]);
    let public = ResistantKey::new(secret.verifying_key()).unwrap();
    let code = Trigger::Branch("main".to_owned());
    let work = Work::new("ours".to_owned(), code, "a".to_owned()).unwrap();
    let machine = Machine::new(secret, work).unwrap();
    desk.enrols(BOX, &Publisher::machine(machine.principal(), Reach::Live));
    let mut version = |id: u8, turn, body: &[u8], key: Option<&ResistantKey>| {
        let ask = ask(BOX, (Right::Live, turn), body);
        let token = machine.token(&ask, [id; 16], START);
        let commission = Commission::new(token, key.cloned(), ask, Manifest::of(body).0);
        let first = desk.brings(&Delivery::Token(Box::new(commission)));
        if first != Settled::Delivered {
            return (first, desk.live(), desk.turn());
        }
        let mut passes = desk.ledger.apps().publishing().passes.iter();
        let pass = *passes.find(|(_, pass)| pass.turn == turn).unwrap().0;
        let part = Delivery::Part(pass, Packed::plain(body));
        assert_eq!(desk.brings(&part), Settled::Delivered);
        let settled = desk.brings(&Delivery::Version(pass));
        (settled, desk.live(), desk.turn())
    };
    let one = Digest::component(b"one");
    let (unshown, ..) = version(1, 1, b"two", None);
    refused(&unshown, "not shown");
    let another = ResistantKey::new(key(4).verifying_key()).unwrap();
    let (stranger, ..) = version(1, 1, b"two", Some(&another));
    refused(&stranger, "");
    let (early, still, _) = version(2, 2, b"two", Some(&public));
    refused(&early, "changed 1 times");
    assert_eq!(still, one);
    let (_, live, now) = version(3, 1, b"two", Some(&public));
    assert_eq!((live, now), (Digest::component(b"two"), 2));
}

#[test]
fn a_live_version_comes_after_the_changes_its_job_knew_of() {
    let mut desk = Desk::trusting(Trust::keys_only().with(Callers::AnyAlgorithm));
    desk.enrols(CI, &jobs(Grant::Live(main())));
    for member in [1, 2, 4] {
        assert_eq!(desk.sees(member, "k", modulus()), Settled::Seen);
    }
    let first = desk.sends("a", (Right::Live, 1), b"two");
    let second = desk.sends("b", (Right::Live, 1), b"three");
    let _placed = desk.brings(&Delivery::Version(first));
    assert_eq!(desk.live(), Digest::component(b"two"));
    refused(&desk.brings(&Delivery::Version(second)), "changed 2 times");
    assert_eq!(desk.live(), Digest::component(b"two"));
}

#[test]
fn an_app_that_goes_takes_its_publishers() {
    let mut desk = Desk::new();
    let other: AppName = "other".parse().unwrap();
    let line = jobs(Grant::Candidates(main())).to_string().into();
    let _early = desk.asks(Install::Enrolment {
        app: other,
        publisher: *BOX.as_bytes(),
        bucket: None,
        line,
    });
    let pass = desk.sends("a", (Right::Candidate, 1), b"two");
    let _gone = desk.asks(Install::Removal(shop()));
    let publishing = desk.ledger.apps().publishing();
    assert_eq!(publishing.publishers.keys().collect::<Vec<_>>(), [&BOX]);
    assert_eq!(publishing.turn(&shop()), 0);
    refused(&desk.brings(&Delivery::Version(pass)), "no pass");

    // One of an app that never was, or is no more, tries none.
    let ask = ask(BOX, (Right::Candidate, 0), b"two");
    let token = token("b", &ask, START);
    let early = self::pass(&token);
    let _taken = desk.brings(&brings(&token, &ask, b"two"));
    let _part = desk.brings(&Delivery::Part(early, Packed::plain(b"two")));
    refused(&desk.brings(&Delivery::Version(early)), "live version");
}

#[test]
fn a_shard_split_off_or_joined_keeps_publishers_and_taken_tokens() {
    let mut desk = Desk::new();
    let pass = desk.sends("a", (Right::Candidate, 1), b"two");
    let one = desk.ledger.apps().publishing();
    let mut joined = Publishing::new();
    joined.join(one);
    assert_eq!(joined.publishers, one.publishers);
    assert_eq!(joined.taken.keys().collect::<Vec<_>>(), [&pass]);
    assert!(joined.passes.is_empty(), "its parts did not come");
    let split = desk.ledger.apps().split_off();
    assert_eq!(split.publishing(), one);
}

#[test]
fn what_is_kept_reads_back() {
    let mut desk = Desk::new();
    let _pass = desk.sends("a", (Right::Candidate, 1), b"two");
    let publishing = desk.ledger.apps().publishing();
    let mut bytes = Vec::new();
    publishing.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Publishing::decode(&mut reader).as_ref(), Ok(publishing));
    assert_eq!(reader.finish(), Ok(()));
    for cut in 0..bytes.len() {
        let read = Publishing::decode(&mut Reader::new(&bytes[..cut]));
        assert!(read.is_err(), "{cut}");
    }
    // Two alike, or out of order, are none that a member wrote.
    let twice = [&2_u32.to_le_bytes()[..], &[5, 5]].concat();
    let read = |entries: &[u8]| {
        in_order(&mut Reader::new(entries), |from| {
            Ok((from.read::<u8>()?, ()))
        })
    };
    assert_eq!(read(&twice), Err(DecodeError::Invalid));
    let order = [&2_u32.to_le_bytes()[..], &[4, 5]].concat();
    assert_eq!(read(&order).map(|read| read.len()), Ok(2));
}

#[test]
fn deliveries_read_back() {
    let public = ResistantKey::new(key(4).verifying_key()).unwrap();
    let manifest = Manifest::of(b"two").0;
    let asked = ask(CI, (Right::PullRequest(7), 3), b"two");
    let commission =
        |key| Commission::new("a.b.c".to_owned(), key, asked.clone(), manifest.clone());
    let pass = Pass::new([9; 32]);
    for delivery in [
        Delivery::Token(Box::new(commission(None))),
        Delivery::Token(Box::new(commission(Some(public.clone())))),
        Delivery::Token(Box::new(Commission::bare(
            "a.b.c".to_owned(),
            Some(public),
            asked,
        ))),
        Delivery::Part(pass, Packed::plain(b"two")),
        Delivery::Trial(pass),
        Delivery::Version(pass),
        Delivery::Format(pass),
    ] {
        let bytes = delivery.encode().unwrap();
        assert_eq!(Delivery::decode(&bytes), Ok(delivery));
        for cut in 0..bytes.len() {
            assert!(Delivery::decode(&bytes[..cut]).is_err(), "{cut}");
        }
        let trailing = [bytes, vec![0]].concat();
        assert!(Delivery::decode(&trailing).is_err());
    }
}
