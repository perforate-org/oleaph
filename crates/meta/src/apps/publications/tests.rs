use std::sync::LazyLock;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::FutureExt as _;
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_jobs::{Contents, Grant, Issuer, Publisher, ServiceKey, Source, Token};
use oleaph_storage::{Install, Lacked};
use proptest::prelude::*;

use super::*;
use crate::alone::Alone;
use crate::apps::bodies::tests::{consignments, of_shop as consignment};
use crate::apps::controllers::Installer;
use crate::client::{deliver, publish, standing as stands};
use crate::{Answer, Call, Enrolling, SpaceName, answer_client, control, enrol, install};

/// When the tests begin, in seconds since 1970.
const NOW: u64 = 1_800_000_000;
/// For how long their tokens hold.
const HOLDS: u64 = 300;

prop_compose! {
    pub(crate) fn publications()(
        publisher in any::<[u8; 16]>(),
        id in any::<[u8; 32]>(),
        (from, until, turn) in any::<(u64, u64, u64)>(),
        consignment in consignments(),
    ) -> Publication {
        Publication {
            publisher: PublisherId::new(publisher),
            token: Slip { id, from, until },
            turn,
            consignment,
        }
    }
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
        turn,
        consignment: consignment(body, debut, &[body]),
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
fn a_job_puts_its_version_once() {
    let meta = meta();
    let first = asked(1, 0, b"one", Debut::Live);
    for _twice in 0..2 {
        assert_eq!(published(&meta, &first, NOW), PLACED);
        assert_eq!(turns(&meta), 1, "it changed the live version once");
    }
    let second = asked(2, 1, b"two", Debut::Live);
    assert_eq!(published(&meta, &second, NOW), PLACED);
    let late = NOW + HOLDS + LIFE;
    assert_eq!(published(&meta, &first, late), PLACED, "it was, long ago");
    let live = versions(&meta)[0].0;
    assert_eq!(live, Digest::component(b"two"), "and does not come back");
    assert_eq!(turns(&meta), 2);
}

#[test]
fn a_job_that_knew_of_fewer_changes_changes_nothing() {
    let meta = meta();
    let installs = |sent: &Consignment| {
        let done = deliver(&meta, &space(), sent, Installer::Operator).now_or_never();
        assert!(matches!(done, Some(Ok(Installing::Installed(_)))));
    };
    installs(&consignment(b"one", Debut::Live, &[b"one"]));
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
fn each_app_s_changes_are_counted_by_themselves() {
    let meta = meta();
    for app in ["blog", "shop", "blog"] {
        let mut txn = meta.begin().now_or_never().unwrap().unwrap();
        let of = (Space::founding().id(), &app.parse().unwrap());
        count(&mut txn, of, None, Digest::component(b"one")).unwrap();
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
    let debut = publication.consignment.debut();
    Publication {
        consignment: consignment(body, debut, &[]),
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
    let claims = format!(
        r#"{{"jti":"{id}","aud":"{audience}","ref":"refs/heads/main","sha":"a",
        "repository":"octo/shop","repository_owner":"octo","repository_id":"74",
        "repository_owner_id":"65","run_id":"9001","actor_id":"12","run_attempt":"1",
        "event_name":"push","ref_type":"branch",
        "workflow_ref":"octo/shop/.github/workflows/deploy.yml@refs/heads/main",
        "iss":"https://token.actions.githubusercontent.com",
        "nbf":{NOW},"iat":{NOW},"exp":{}}}"#,
        NOW + HOLDS
    );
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
        assert_eq!(publication.turn, 7);
        assert_eq!(publication.token.from, NOW);
        assert_eq!(publication.token.until, NOW + HOLDS);
        assert_eq!(publication.consignment, consignment(b"one", debut, &[]));
    }

    let asks = ask(Right::Live, b"one");
    let token = vouched("a", &asks.audience());
    let admission = Admission::of(&live, &asks, &token).unwrap();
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
