use std::sync::LazyLock;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::FutureExt as _;
use oleaph_changes::Change;
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_jobs::{Contents, Grant, Issuer, Publisher, ServiceKey, Source, Token};
use oleaph_storage::{Config, Digest, Edition, Install, Lacked};
use proptest::prelude::*;

use super::*;
use crate::alone::Alone;
use crate::apps::bodies::tests::{consignments, of_app, of_shop as consignment};
use crate::apps::controllers::Installer;
use crate::apps::data::stand_ins::Leaving;
use crate::apps::data::starting::tests::set_up;
use crate::apps::rollouts::{Rolling, Steering};
use crate::remote::client::{deliver, history, publish, standing as stands, steer};
use crate::{Answer, Call, Enrolling, SpaceName, answer_client, control, enrol, install, registry};

/// When the tests begin, in seconds since 1970.
const NOW: u64 = 1_800_000_000;
/// For how long their tokens hold.
const HOLDS: u64 = 300;

prop_compose! {
    pub(crate) fn publications()(
        publisher in any::<[u8; 16]>(),
        id in any::<[u8; 32]>(),
        (from, until, number) in any::<(u64, u64, u64)>(),
        consignment in consignments(),
        of in 0..4_u8,
    ) -> Publication {
        Publication {
            publisher: PublisherId::new(publisher),
            token: Slip { id, from, until },
            origin: origin(),
            deed: match of {
                0 => Deed::Version { turn: number, consignment },
                1 => Deed::StandIn { number, consignment },
                2 => Deed::Rollout { turn: number, plan: Plan::default(), consignment },
                _ => Deed::Closing { number },
            },
        }
    }
}

fn origin() -> Origin {
    crate::apps::history::tests::ORIGIN.parse().unwrap()
}

const PUBLISHER: PublisherId = PublisherId::new([1; 16]);

/// The jobs for pushes to the main branch of a repository, for the shop.
fn enrolment(grant: Grant) -> Enrolment {
    let publisher = Publisher::new(
        Issuer::github(),
        74,
        65,
        ".github/workflows/deploy.yml".to_owned(),
        grant,
    );
    Enrolment::new("shop".parse().unwrap(), publisher.unwrap())
}

fn main() -> Source {
    Source::Branch("main".to_owned())
}

/// The meta shard with [`PUBLISHER`] enrolled for the shop.
fn meta() -> Alone {
    let meta = Alone::empty();
    enrols(
        &meta,
        &Enrolling::Add(PUBLISHER, enrolment(Grant::Live(main()))),
    );
    meta
}

fn space() -> SpaceName {
    SpaceName::default_name()
}

fn enrols(meta: &Alone, enrolling: &Enrolling) {
    let done = enrol(meta, &space(), enrolling).now_or_never();
    drop(done.unwrap().unwrap());
}

/// What the job with the token `token` asks for after `turn` changes: `body`,
/// all of which it sends.
fn asked(token: u8, turn: u64, body: &[u8], debut: Debut) -> Publication {
    Publication {
        publisher: PUBLISHER,
        token: Slip {
            id: [token; 32],
            from: NOW,
            until: NOW + HOLDS,
        },
        origin: origin(),
        deed: Deed::Version {
            turn,
            consignment: consignment(body, debut, &[body]),
        },
    }
}

fn published(meta: &Alone, publication: &Publication, now: u64) -> Published {
    let done = publish(meta, &space(), publication, now).now_or_never();
    done.unwrap().unwrap()
}

fn turns(meta: &Alone) -> u64 {
    let read = stands(meta, &space(), PUBLISHER).now_or_never();
    read.unwrap().unwrap().unwrap().turn()
}

/// The live version of each app, and those tried.
fn versions(meta: &Alone) -> Vec<(Digest, Vec<Digest>)> {
    let read = meta.read(|state| crate::apps::Apps::read(state.kv(), Ok).unwrap());
    let apps = read.now_or_never().unwrap().unwrap();
    apps.of(Space::founding().id())
        .map(|(_, editions)| (editions.live(), editions.tried().to_vec()))
        .collect()
}

fn passes(meta: &Alone) -> usize {
    let read = meta.read(|state| {
        let within = state
            .kv()
            .range(Bound::Included(PASSES), Bound::Excluded(b"passes0"));
        within.map(|entry| drop(entry.unwrap())).count()
    });
    read.now_or_never().unwrap().unwrap()
}

const PLACED: Published = Published::Installing(Installing::Installed(Space::founding()));

#[test]
fn a_publisher_stands_with_the_version_that_is_to_be_live() {
    let meta = meta();
    let live = || {
        let read = stands(&meta, &space(), PUBLISHER).now_or_never();
        read.unwrap().unwrap().unwrap().live()
    };
    assert_eq!(live(), None, "there is no app yet");
    assert_eq!(
        published(&meta, &asked(1, 0, b"one", Debut::Live), NOW),
        PLACED
    );
    assert_eq!(live(), Some(Digest::component(b"one")));
    let read = stands(&meta, &space(), PUBLISHER).now_or_never();
    let other = Digest::component(b"two");
    let moved = read.unwrap().unwrap().unwrap().towards(other);
    assert_eq!(moved.live(), Some(other));
}

//= docs/apps.md#show-a-pull-request
//# good for one version and its files
#[test]
fn a_job_puts_its_version_once() {
    let meta = meta();
    let first = asked(1, 0, b"one", Debut::Live);
    for _twice in 0..2 {
        assert_eq!(published(&meta, &first, NOW), PLACED);
        assert_eq!(turns(&meta), 1, "it changed the live version once");
    }
    let second = asked(2, 1, b"two", Debut::Live);
    assert_eq!(published(&meta, &second, NOW), PLACED);
    let shop = "shop".parse().unwrap();
    let told = history(&meta, (&space(), &shop), Installer::Operator).now_or_never();
    let told = told.unwrap().unwrap().unwrap();
    let by = Author::Publisher(PUBLISHER, origin());
    let entries: Vec<_> = told
        .iter()
        .map(|told| (told.at(), told.change(), told.by()))
        .collect();
    assert_eq!(entries, [(NOW, &Change::Live, &by); 2]);
    let late = NOW + HOLDS + LIFE;
    assert_eq!(published(&meta, &first, late), PLACED, "it was, long ago");
    let live = versions(&meta)[0].0;
    assert_eq!(live, Digest::component(b"two"), "and does not come back");
    assert_eq!(turns(&meta), 2);
}

//= docs/apps.md#show-a-pull-request
//# A job is refused when the live version changed after the job looked, so a
//# slow job does not undo a newer one or a rollback.
#[test]
fn a_job_that_knew_of_fewer_changes_changes_nothing() {
    let meta = meta();
    let installs = |sent: &Consignment| {
        let done = deliver(&meta, &space(), sent, (Installer::Operator, NOW)).now_or_never();
        assert!(matches!(done, Some(Ok(Installing::Installed(_)))));
    };
    installs(&consignment(b"one", Debut::Live, &[b"one"]));
    set_up(&meta, Space::founding().id());
    installs(&consignment(b"one", Debut::Live, &[b"one"]));
    assert_eq!(turns(&meta), 1, "the same version again is no change");
    installs(&consignment(b"two", Debut::Live, &[b"two"]));
    let back = Install::Switch {
        app: "shop".parse().unwrap(),
        digest: Digest::component(b"one"),
    };
    for _twice in 0..2 {
        let done = install(&meta, &space(), &back).now_or_never();
        assert!(matches!(done, Some(Ok(Installing::Installed(_)))));
    }
    assert_eq!(turns(&meta), 3, "going back is one");
    let late = asked(1, 1, b"two", Debut::Live);
    assert_eq!(published(&meta, &late, NOW), Published::Overtaken(3));
    assert_eq!(versions(&meta)[0].0, Digest::component(b"one"));

    let tried = asked(2, 0, b"three", Debut::Trial);
    assert_eq!(published(&meta, &tried, NOW), PLACED, "beside the live one");
    assert_eq!(turns(&meta), 3, "which it does not change");
    let (live, beside) = versions(&meta).remove(0);
    assert_eq!(live, Digest::component(b"one"));
    assert!(beside.contains(&Digest::component(b"three")), "{beside:?}");
}

#[test]
fn a_job_has_its_version_go_to_some_people_first() {
    let meta = meta();
    assert_eq!(
        published(&meta, &asked(1, 0, b"one", Debut::Live), NOW),
        PLACED
    );
    set_up(&meta, Space::founding().id());
    let slowly = |token, turn, body: &[u8]| Publication {
        deed: Deed::Rollout {
            turn,
            plan: "5% 1h".parse().unwrap(),
            consignment: consignment(body, Debut::Trial, &[body]),
        },
        ..asked(token, turn, body, Debut::Trial)
    };
    let late = published(&meta, &slowly(2, 0, b"two"), NOW);
    assert_eq!(late, Published::Overtaken(1), "it looked before the first");
    let second = slowly(3, 1, b"two");
    for _twice in 0..2 {
        assert_eq!(published(&meta, &second, NOW), PLACED);
        assert_eq!(turns(&meta), 2);
    }
    let live = versions(&meta)[0].0;
    assert_eq!(live, Digest::component(b"one"), "for all but some");
    let of = (&space(), &"shop".parse().unwrap());
    let by = (Installer::Operator, NOW);
    let going = steer(&meta, of, &Steering::Tell, by).now_or_never();
    let Some(Ok(Rolling::Underway(_, rollout))) = going else {
        panic!("{going:?}");
    };
    assert_eq!(rollout.version(), Edition::of(Digest::component(b"two")));
    assert!(rollout.underway().goes_by(&"5% 1h".parse().unwrap()));
    let read = history(&meta, of, Installer::Operator).now_or_never();
    let read = read.unwrap().unwrap().unwrap();
    let entries: Vec<_> = read.iter().map(|told| (told.change(), told.by())).collect();
    let author = Author::Publisher(PUBLISHER, origin());
    let shared = Change::Shared("5%".parse().unwrap());
    assert_eq!(
        entries,
        [
            (&shared, &author),
            (&Change::Tried, &author),
            (&Change::Live, &author)
        ]
    );
}

#[test]
fn each_app_s_changes_are_counted_by_themselves() {
    let meta = meta();
    for app in ["blog", "shop", "blog"] {
        let mut txn = meta.begin().now_or_never().unwrap().unwrap();
        let of = (Space::founding().id(), &app.parse().unwrap());
        count(&mut txn, of).unwrap();
        let _version = txn.commit().now_or_never().unwrap().unwrap();
    }
    assert_eq!(turns(&meta), 1, "the shop's");
}

#[test]
fn a_token_is_taken_while_it_holds() {
    let meta = meta();
    let first = asked(1, 0, b"one", Debut::Live);
    for never in [NOW - 1, NOW + HOLDS] {
        assert_eq!(published(&meta, &first, never), Published::Expired);
    }
    assert_eq!(passes(&meta), 0);
    assert_eq!(published(&meta, &first, NOW + HOLDS - 1), PLACED);
}

/// `publication`, before it sends any part.
fn unsent(publication: &Publication, body: &[u8]) -> Publication {
    Publication {
        deed: Deed::Version {
            turn: 0,
            consignment: consignment(body, Debut::Live, &[]),
        },
        ..publication.clone()
    }
}

#[test]
fn a_version_may_take_longer_to_arrive_than_its_token_holds() {
    let taken = NOW + HOLDS - 1;
    for (arrives, came) in [
        (taken + LIFE - 1, PLACED),
        (taken + LIFE, Published::Expired),
    ] {
        let meta = meta();
        let whole = asked(1, 0, b"one", Debut::Live);
        let lacking = Installing::Lacking(vec![Lacked::new(Digest::component(b"one"), None)]);
        assert_eq!(
            published(&meta, &unsent(&whole, b"one"), taken),
            Published::Installing(lacking)
        );
        assert_eq!(published(&meta, &whole, arrives), came);
    }
}

#[test]
fn a_pass_does_not_outlive_its_publisher_or_the_version_it_was_for() {
    let whole = asked(1, 0, b"one", Debut::Live);
    let begun = || {
        let meta = meta();
        drop(published(&meta, &unsent(&whole, b"one"), NOW));
        meta
    };
    let struck = begun();
    enrols(&struck, &Enrolling::Remove(PUBLISHER));
    assert_eq!(published(&struck, &whole, NOW), Published::Struck);
    let none = stands(&struck, &space(), PUBLISHER).now_or_never();
    assert_eq!(none.unwrap().unwrap(), None);

    let overtaken = begun();
    let other = asked(2, 0, b"two", Debut::Live);
    assert_eq!(published(&overtaken, &other, NOW), PLACED);
    assert_eq!(published(&overtaken, &whole, NOW), Published::Overtaken(1));
}

#[test]
fn a_publisher_of_another_app_is_none_of_this() {
    let meta = Alone::empty();
    let grant = Grant::Live(main());
    let other = enrolment(grant).publisher().clone();
    let blog = Enrolment::new("blog".parse().unwrap(), other);
    enrols(&meta, &Enrolling::Add(PUBLISHER, blog));
    let shop = asked(1, 0, b"one", Debut::Live);
    assert_eq!(published(&meta, &shop, NOW), Published::Struck);
    assert_eq!(versions(&meta), []);
}

#[test]
fn a_pass_is_kept_while_its_token_could_be_taken_again() {
    let meta = meta();
    let mut long = asked(1, 0, b"one", Debut::Live);
    long.token.until = NOW + LIFE + 60;
    let short = asked(2, 1, b"two", Debut::Live);
    assert_eq!(published(&meta, &long, NOW), PLACED);
    assert_eq!(published(&meta, &short, NOW), PLACED);
    assert_eq!(passes(&meta), 2);
    let next = |token, turn, from| {
        let mut next = asked(token, turn, b"three", Debut::Live);
        next.token.from = from;
        next.token.until = from + 1;
        published(&meta, &next, from)
    };
    assert_eq!(next(3, 2, NOW + LIFE - 1), PLACED);
    assert_eq!(passes(&meta), 3, "all may be of use");
    assert_eq!(next(4, 3, NOW + LIFE), PLACED);
    assert_eq!(passes(&meta), 3, "the short one's went");
    assert_eq!(next(5, 3, NOW + LIFE + 60), PLACED);
    assert_eq!(passes(&meta), 3, "and then the long one's");
}

#[test]
fn an_app_installed_anew_has_no_changes_behind_it() {
    let meta = meta();
    let first = asked(1, 0, b"one", Debut::Live);
    assert_eq!(published(&meta, &first, NOW), PLACED);
    let removal = Install::Removal("shop".parse().unwrap());
    let removed = install(&meta, &space(), &removal).now_or_never();
    assert!(matches!(removed, Some(Ok(Installing::Installed(_)))));
    enrols(
        &meta,
        &Enrolling::Add(PUBLISHER, enrolment(Grant::Live(main()))),
    );
    assert_eq!(turns(&meta), 0);
}

/// No other node to ask.
struct Nobody;

impl crate::Ask for Nobody {
    async fn ask(&self, _: NodeId, _: &Peer, _: &Call) -> io::Result<Answer> {
        Err(io::Error::other("nobody to ask"))
    }
}

#[test]
fn a_node_reads_how_a_publisher_stands() {
    let replica = meta();
    let first = asked(1, 0, b"one", Debut::Live);
    assert_eq!(published(&replica, &first, NOW), PLACED);
    let meta = crate::Meta::new(&replica, &Nobody);
    let turn = |id| {
        let standing = meta.standing(space(), id).now_or_never().unwrap().unwrap();
        standing.map(|standing| standing.turn())
    };
    assert_eq!(turn(PUBLISHER), Some(1), "the live version changed once");
    assert_eq!(turn(PublisherId::new([9; 16])), None);
}

#[test]
fn only_a_node_says_that_a_token_was_checked() {
    let meta = meta();
    let key = {
        use oleaph_crypto::{KeyPurpose, NodeSecret};
        NodeSecret::from_seed([1; 32]).public_key(KeyPurpose::Transport)
    };
    let them = key.to_string().parse().unwrap();
    drop(control(&meta, &space(), &them).now_or_never());
    let first = asked(1, 0, b"one", Debut::Live);
    for call in [
        Call::Publish(space(), first),
        Call::Standing(space(), PUBLISHER),
    ] {
        let answered = answer_client(&meta, &call, &key).now_or_never().unwrap();
        assert!(
            !matches!(answered, Some(Answer::Published(_) | Answer::Standing(_))),
            "{call:?} from a client"
        );
    }
    assert_eq!(versions(&meta), []);
}

static PAIR: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

/// What GitHub says of a job for a push to the main branch, whose token is
/// called `id` and says `audience`.
fn vouched(id: &str, audience: &str) -> Vouched {
    vouched_as(id, audience, &[])
}

/// The same, where it says the second of each of `instead` for the first.
fn vouched_as(id: &str, audience: &str, instead: &[(&str, &str)]) -> Vouched {
    let mut claims = format!(
        r#"{{"jti":"{id}","aud":"{audience}","ref":"refs/heads/main","sha":"a",
        "repository":"octo/shop","repository_owner":"octo","repository_id":"74",
        "repository_owner_id":"65","run_id":"9001","actor_id":"12","run_attempt":"1",
        "event_name":"push","ref_type":"branch",
        "workflow_ref":"octo/shop/.github/workflows/deploy.yml@refs/heads/main",
        "iss":"https://token.actions.githubusercontent.com",
        "nbf":{NOW},"iat":{NOW},"exp":{}}}"#,
        NOW + HOLDS
    );
    for (said, says) in instead {
        claims = claims.replace(said, says);
    }
    let [header, claims] =
        [r#"{"alg":"RS256","kid":"one"}"#, &claims].map(|part| URL_SAFE_NO_PAD.encode(part));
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
    let der = PAIR.public_key().as_ref();
    let modulus = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
    let modulus = modulus.last_chunk::<256>().unwrap().to_vec();
    let key = ServiceKey::new("one".to_owned(), modulus).unwrap();
    let token = format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature));
    let token = Token::read(&token).unwrap();
    token.check(&Issuer::github(), &key).unwrap()
}

fn ask(right: Right, body: &[u8]) -> Ask {
    let body = Digest::component(body).bytes().try_into().unwrap();
    Ask::new(PUBLISHER, right, Contents::new(body, [0; 32]), 7)
}

#[test]
fn a_node_admits_what_the_token_was_asked_for() {
    let live = enrolment(Grant::Live(main()));
    let admits = |enrolment: &Enrolment, ask: &Ask, vouched: &Vouched, debut| {
        Admission::of(enrolment, ask, vouched)?.brings(consignment(b"one", debut, &[]))
    };
    for (right, debut) in [(Right::Live, Debut::Live), (Right::Candidate, Debut::Trial)] {
        let asks = ask(right, b"one");
        let vouched = vouched("a", &asks.audience());
        let publication = admits(&live, &asks, &vouched, debut).unwrap();
        assert_eq!(publication.publisher, PUBLISHER);
        assert_eq!(publication.token.from, NOW);
        assert_eq!(publication.token.until, NOW + HOLDS);
        assert_eq!(publication.origin, Origin::of(&vouched));
        let brought = Deed::Version {
            turn: 7,
            consignment: consignment(b"one", debut, &[]),
        };
        assert_eq!(publication.deed, brought);
    }

    let plan: Plan = "5% 1h".parse().unwrap();
    let slowly = ask(Right::Live, b"one").by(plan.to_string());
    let token = vouched("a", &slowly.audience());
    let publication = admits(&live, &slowly, &token, Debut::Trial).unwrap();
    assert_eq!(publication.plan(), Some(&plan));
    let brought = Deed::Rollout {
        turn: 7,
        plan,
        consignment: consignment(b"one", Debut::Trial, &[]),
    };
    assert_eq!(publication.deed, brought);
    for (asks, debut) in [
        (slowly, Debut::Live),
        (ask(Right::Live, b"one"), Debut::Trial),
        (ask(Right::Live, b"one").by("5%".to_owned()), Debut::Trial),
        (
            ask(Right::Candidate, b"one").by("5% 1h".to_owned()),
            Debut::Trial,
        ),
    ] {
        let refused = admits(&live, &asks, &vouched("a", &asks.audience()), debut);
        assert_eq!(refused, Err(Inadmissible::Otherwise), "{asks:?}");
    }

    let asks = ask(Right::Live, b"one");
    let admission = Admission::of(&live, &asks, &vouched("a", &asks.audience())).unwrap();
    for (now, holds) in [
        (NOW - 1, false),
        (NOW, true),
        (NOW + HOLDS - 1, true),
        (NOW + HOLDS, false),
    ] {
        let at = UNIX_EPOCH.checked_add(Duration::from_secs(now)).unwrap();
        assert_eq!(admission.holds_at(at), holds, "{now}");
    }
    let of = |id| {
        let vouched = vouched(id, &asks.audience());
        admits(&live, &asks, &vouched, Debut::Live)
            .unwrap()
            .token
            .id
    };
    assert_eq!(of("a"), of("a"));
    assert_ne!(of("a"), of("b"), "each token is known by its own id");

    let otherwise = Err(Inadmissible::Otherwise);
    let more = ask(Right::Candidate, b"one");
    assert_eq!(admits(&live, &more, &token, Debut::Trial), otherwise);
    assert_eq!(admits(&live, &asks, &token, Debut::Trial), otherwise);
    let other = ask(Right::Live, b"two");
    let its = vouched("a", &other.audience());
    assert_eq!(admits(&live, &other, &its, Debut::Live), otherwise);
    let blog = Enrolment::new("blog".parse().unwrap(), live.publisher().clone());
    assert_eq!(admits(&blog, &asks, &token, Debut::Live), otherwise);

    let candidate = enrolment(Grant::Candidates(main()));
    let refused = admits(&candidate, &asks, &token, Debut::Live);
    assert!(
        matches!(refused, Err(Inadmissible::Refused(_))),
        "{refused:?}"
    );
}

#[test]
fn a_pass_of_no_known_stage_does_not_read() {
    let pass = Pass {
        until: 1,
        kept: 2,
        stage: Stage::Open,
    };
    let mut record = pass.encode();
    assert_eq!(Pass::decode(&record), Ok(pass));
    *record.last_mut().unwrap() = 3;
    assert_eq!(Pass::decode(&record), Err(DecodeError::Tag(3)));
}

#[test]
fn tokens_count_seconds_from_the_epoch() {
    let after = |millis| {
        UNIX_EPOCH
            .checked_add(Duration::from_millis(millis))
            .unwrap()
    };
    assert_eq!(seconds(after(1_632_492_967_900)), 1_632_492_967);
    assert_eq!(seconds(UNIX_EPOCH), 0);
    let before = UNIX_EPOCH.checked_sub(Duration::from_secs(1)).unwrap();
    assert_eq!(seconds(before), 0);
}

/// The meta shard with [`PUBLISHER`] enrolled for the shop's pull requests.
fn for_pulls() -> Alone {
    let meta = Alone::empty();
    enrols(
        &meta,
        &Enrolling::Add(PUBLISHER, enrolment(Grant::PullRequests)),
    );
    meta
}

/// What the job with the token `token`, given out at `now`, does.
fn does(token: u8, now: u64, deed: Deed) -> Publication {
    Publication {
        publisher: PUBLISHER,
        token: Slip {
            id: [token; 32],
            from: now,
            until: now.saturating_add(HOLDS),
        },
        origin: origin(),
        deed,
    }
}

/// That `body` is put, all of it sent, for the pull request `number`.
fn puts(number: u64, body: &[u8]) -> Deed {
    let app = format!("shop-pr-{number}");
    Deed::StandIn {
        number,
        consignment: of_app(&app, body, Debut::Live, &[body]),
    }
}

/// The names of the installed apps, and of those to be erased at `now`.
fn names(meta: &Alone, now: u64) -> [Vec<String>; 2] {
    let read = meta.read(|state| crate::apps::Apps::read(state.kv(), Ok).unwrap());
    let apps = read.now_or_never().unwrap().unwrap();
    let id = Space::founding().id();
    let mut whole = Vec::new();
    apps.encode(&mut whole).unwrap();
    let installed = apps.of(id).map(|(app, _)| app.to_string()).collect();
    let registry = registry(meta).now_or_never().unwrap().unwrap();
    let at = UNIX_EPOCH.checked_add(Duration::from_secs(now)).unwrap();
    let leaving = registry.leaving(id, at);
    let erased = leaving.filter(|(_, how)| *how == Leaving::Erased);
    let erased = erased.map(|(app, _)| app.to_string()).collect();
    [installed, erased]
}

/// What came of the operator's installing `app` at `now`.
fn installs_at(meta: &Alone, app: &str, now: u64) -> Installing {
    let sent = of_app(app, b"own", Debut::Live, &[b"own"]);
    let done = deliver(meta, &space(), &sent, (Installer::Operator, now)).now_or_never();
    done.unwrap().unwrap()
}

fn installs(meta: &Alone, app: &str) {
    let done = installs_at(meta, app, NOW);
    assert!(matches!(done, Installing::Installed(_)));
}

#[test]
fn a_pull_request_has_an_app_of_its_own_until_it_closes() {
    let meta = for_pulls();
    installs(&meta, "shop");
    assert_eq!(
        published(&meta, &does(1, NOW, puts(12, b"one")), NOW),
        PLACED
    );
    assert_eq!(
        published(&meta, &does(2, NOW, puts(12, b"two")), NOW),
        PLACED
    );
    let there = ["shop", "shop-pr-12"].map(str::to_owned).to_vec();
    assert_eq!(names(&meta, NOW), [there, vec![]]);
    let live: Vec<_> = versions(&meta).into_iter().map(|(live, _)| live).collect();
    assert_eq!(
        live,
        [Digest::component(b"own"), Digest::component(b"two")],
        "the app itself is as it was"
    );

    let closes = does(3, NOW + 1, Deed::Closing { number: 12 });
    assert_eq!(published(&meta, &closes, NOW + 1), PLACED);
    let gone = [vec!["shop".to_owned()], vec!["shop-pr-12".to_owned()]];
    assert_eq!(names(&meta, NOW + 1), gone);
    let again = does(4, NOW + 2, Deed::Closing { number: 12 });
    assert_eq!(published(&meta, &again, NOW + 2), PLACED, "closed as it is");
    assert_eq!(names(&meta, NOW + 1), gone);

    let back = does(5, NOW + 3, puts(12, b"one"));
    assert_eq!(published(&meta, &back, NOW + 3), PLACED, "it was reopened");
    assert_eq!(names(&meta, NOW + 3)[1], Vec::<String>::new());
}

//= docs/apps.md#set-an-app-up-once
//# is set up with the config of the app itself.
#[test]
fn a_stand_in_is_set_up_as_its_app_is() {
    let meta = for_pulls();
    let tells = |config: &[u8]| {
        let telling = Install::Config {
            app: "shop".parse().unwrap(),
            config: Config::new(config).unwrap(),
        };
        let told = install(&meta, &space(), &telling).now_or_never().unwrap();
        assert!(matches!(told, Ok(Installing::Installed(_))), "{told:?}");
    };
    let told = |app: &str| {
        let registry = registry(&meta).now_or_never().unwrap().unwrap();
        let mut configs = registry.configs(Space::founding().id());
        let its = configs.find(|(name, _)| name.as_str() == app);
        its.map(|(_, config)| config.bytes().to_vec())
    };
    tells(b"one");
    let shows = |token, number| {
        let its = does(token, NOW, puts(number, b"one"));
        assert_eq!(published(&meta, &its, NOW), PLACED);
    };
    shows(1, 1);
    assert_eq!(told("shop-pr-1").as_deref(), Some(&b"one"[..]));
    tells(b"");
    shows(2, 1);
    assert_eq!(told("shop-pr-1"), None, "as its app is now");
}

//= docs/apps.md#show-a-pull-request
//# An app of your own gets such a name two days after the app for the pull
//# request went, at the earliest.
#[test]
fn an_app_in_its_own_right_never_goes_with_a_pull_request() {
    let meta = for_pulls();
    installs(&meta, "shop-pr-1");
    let puts_its = does(1, NOW, puts(1, b"one"));
    assert_eq!(published(&meta, &puts_its, NOW), Published::Occupied);
    let closes = |token, number| does(token, NOW, Deed::Closing { number });
    assert_eq!(published(&meta, &closes(2, 1), NOW), PLACED);
    let own = vec!["shop-pr-1".to_owned()];
    assert_eq!(names(&meta, NOW), [own, vec![]]);

    assert_eq!(
        published(&meta, &does(3, NOW, puts(2, b"one")), NOW),
        PLACED
    );
    let lent = Installing::Lent(Space::founding());
    assert_eq!(installs_at(&meta, "shop-pr-2", NOW), lent);
    assert_eq!(published(&meta, &closes(4, 2), NOW), PLACED);
    let free = NOW + 2 * 24 * 60 * 60;
    assert_eq!(installs_at(&meta, "shop-pr-2", free - 1), lent);
    // A node that is behind sees it closed, and erases nothing that late.
    let one = "shop-pr-1".to_owned();
    let day = NOW + 24 * 60 * 60;
    let two = vec!["shop-pr-2".to_owned()];
    assert_eq!(names(&meta, day - 1), [vec![one.clone()], two]);
    assert_eq!(names(&meta, day), [vec![one.clone()], vec![]]);
    let done = installs_at(&meta, "shop-pr-2", free);
    assert!(matches!(done, Installing::Installed(_)), "{done:?}");
    assert_eq!(
        names(&meta, free),
        [vec![one, "shop-pr-2".to_owned()], vec![]]
    );
}

#[test]
fn an_app_takes_a_name_over_from_a_stand_in_without_its_versions() {
    let meta = for_pulls();
    let puts_it = does(1, NOW, puts(1, b"one"));
    assert_eq!(published(&meta, &puts_it, NOW), PLACED);
    // It lasted as long as it may, and nothing removed it since.
    let free = NOW + 16 * 24 * 60 * 60;
    let own = installs_at(&meta, "shop-pr-1", free);
    assert!(matches!(own, Installing::Installed(_)), "{own:?}");
    assert_eq!(versions(&meta), [(Digest::component(b"own"), vec![])]);
    let [installed, erased] = names(&meta, free);
    assert_eq!((installed.len(), erased.len()), (1, 0));
    // It is no stand-in any more, which would go now.
    let next = does(2, free, puts(2, b"two"));
    assert_eq!(published(&meta, &next, free), PLACED);
    let both = ["shop-pr-1", "shop-pr-2"].map(str::to_owned).to_vec();
    assert_eq!(names(&meta, free), [both, vec![]]);
}

#[test]
fn a_stand_in_that_closes_late_is_erased_no_longer_for_it() {
    let days = |days: u64| NOW + days * 24 * 60 * 60;
    let meta = for_pulls();
    let puts_it = does(1, NOW, puts(1, b"one"));
    assert_eq!(published(&meta, &puts_it, NOW), PLACED);
    let closes = |token, now| {
        let closing = does(token, now, Deed::Closing { number: 1 });
        assert_eq!(published(&meta, &closing, now), PLACED);
        names(&meta, now)
    };
    let its = vec!["shop-pr-1".to_owned()];
    assert_eq!(closes(2, days(15) - 1), [vec![], its]);
    assert_eq!(closes(3, days(15)), [Vec::<String>::new(), vec![]]);
}

//= docs/apps.md#show-a-pull-request
//# The app is removed 14 days after its last version if no job closes it.
//= docs/apps.md#show-a-pull-request
//# An app has at most 10 of these at a time.
#[test]
fn an_app_has_so_many_stand_ins_at_once_and_each_for_so_long() {
    let days = |days: u64| NOW + days * 24 * 60 * 60;
    let meta = for_pulls();
    for number in 1..=10 {
        let its = does(u8::try_from(number).unwrap(), NOW, puts(number, b"one"));
        assert_eq!(published(&meta, &its, NOW), PLACED, "{number}");
    }
    let more = |token, now, number| published(&meta, &does(token, now, puts(number, b"two")), now);
    assert_eq!(more(11, NOW, 11), Published::Crowded);
    assert_eq!(more(12, days(1), 10), PLACED, "one of them, again");
    let last = days(14) - 1;
    assert_eq!(names(&meta, last)[1], Vec::<String>::new());
    assert_eq!(more(13, last, 11), Published::Crowded);
    assert_eq!(names(&meta, days(14))[1].len(), 9, "all but the tenth");
    assert_eq!(more(14, days(14), 11), PLACED);
    let left = ["shop-pr-10", "shop-pr-11"].map(str::to_owned).to_vec();
    let [installed, erased] = names(&meta, days(14));
    assert_eq!((installed, erased.len()), (left.clone(), 9));

    assert_eq!(more(15, days(15) - 1, 11), PLACED);
    assert_eq!(
        names(&meta, days(15) - 1)[1].len(),
        9,
        "for the shards to see"
    );
    let tenth = vec!["shop-pr-10".to_owned()];
    assert_eq!(names(&meta, days(15)), [left, tenth]);
}

#[test]
fn a_node_admits_what_a_pull_request_s_token_was_asked_for() {
    let pulls = enrolment(Grant::PullRequests);
    let pull = |ask: &Ask| {
        let claims = [
            ("refs/heads/main", "refs/pull/12/merge"),
            (r#""push","ref_type":"branch""#, r#""pull_request""#),
        ];
        vouched_as("a", &ask.audience(), &claims)
    };
    let puts_it = ask(Right::PullRequest(12), b"one");
    let admission = || Admission::of(&pulls, &puts_it, &pull(&puts_it)).unwrap();
    assert_eq!(admission().app.as_str(), "shop-pr-12");
    let sent = of_app("shop-pr-12", b"one", Debut::Live, &[]);
    let brought = admission().brings(sent.clone()).unwrap();
    let deed = Deed::StandIn {
        number: 12,
        consignment: sent.clone(),
    };
    assert_eq!(brought.deed, deed);
    for other in [
        consignment(b"one", Debut::Live, &[]),
        of_app("shop-pr-12", b"two", Debut::Live, &[]),
        of_app("shop-pr-12", b"one", Debut::Trial, &[]),
    ] {
        assert_eq!(admission().brings(other), Err(Inadmissible::Otherwise));
    }
    assert_eq!(admission().closes(), Err(Inadmissible::Otherwise));

    let removes_it = ask(Right::Closing(12), b"one");
    let removal = || Admission::of(&pulls, &removes_it, &pull(&removes_it)).unwrap();
    assert_eq!(removal().app.as_str(), "shop-pr-12");
    let closed = removal().closes().unwrap();
    assert_eq!(closed.deed, Deed::Closing { number: 12 });
    assert_eq!(removal().brings(sent), Err(Inadmissible::Otherwise));

    let long = "a".repeat(60).parse().unwrap();
    let long = Enrolment::new(long, pulls.publisher().clone());
    let refused = Admission::of(&long, &puts_it, &pull(&puts_it));
    assert_eq!(refused, Err(Inadmissible::Long));
}
