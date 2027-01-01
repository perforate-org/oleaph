mod files;
mod machine;

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt as _;
use hyper::header::CONTENT_TYPE;
use oleaph_codec::put_bytes;
use oleaph_data::Format;
use oleaph_doors::senders::{Act, Senders};
use oleaph_jobs::{Grant, Issuer, Publisher, ServiceKey, Source};
use oleaph_makings::Makings;
use oleaph_meta::{Enrolment, Installing, Misfit, Publication, Published, Space};
use oleaph_objects::{Catalog, Memory, Store};
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions, Lacked, Manifest, Unadmitted};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::*;
use crate::keys::{AGAIN, FRESH};

const ISSUER: &str = "https://token.actions.githubusercontent.com";
const FILES: [u8; 32] = [0xab; 32];

/// The pages of GitHub's, or none while it is out of reach, and how often its
/// keys were asked for.
#[derive(Debug, Default)]
struct Site {
    /// The names it lists its key by.
    keys: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<String>>,
}

impl Pages for Arc<Site> {
    async fn page(&self, url: String) -> io::Result<Vec<u8>> {
        self.asked.lock().push(url.clone());
        let named = self.keys.lock().clone();
        if named.is_empty() {
            return Err(io::Error::other("out of reach"));
        }
        let list = format!("{ISSUER}/keys");
        if url == list {
            let keys: Vec<_> = named
                .iter()
                .map(|name| {
                    let n = URL_SAFE_NO_PAD.encode(modulus());
                    json!({"kty": "RSA", "alg": "RS256", "kid": name, "e": "AQAB", "n": n})
                })
                .collect();
            return Ok(json!({"keys": keys}).to_string().into_bytes());
        }
        assert_eq!(url, format!("{ISSUER}/.well-known/openid-configuration"));
        Ok(json!({"issuer": ISSUER, "jwks_uri": list})
            .to_string()
            .into_bytes())
    }
}

/// The publisher [`ID`] of the space `games`, what publishing is to come to,
/// at first and then, and what was published.
#[derive(Debug)]
struct Book {
    comes: Mutex<Result<Came, Unpublished>>,
    then: Mutex<Option<Came>>,
    published: Mutex<Vec<(Publication, Warrant)>>,
    /// What the space keeps, and the versions of the shop.
    objects: Memory,
    kept: Mutex<Option<Editions>>,
    /// The version of it that the records have live.
    wanted: Mutex<Option<Digest>>,
}

/// What the live version says it was built with and from.
const BUILT: &[u8] = br#"{"go":"go1.27.5","sdk":"v0.3.1","commit":"72e129e4"}"#;

const ID: PublisherId = PublisherId::new([7; 16]);

fn enrolment(grant: Grant) -> Enrolment {
    let workflow = ".github/workflows/deploy.yml".to_owned();
    let publisher = Publisher::new(Issuer::github(), 74, 65, workflow, grant).unwrap();
    Enrolment::new("shop".parse().unwrap(), publisher)
}

fn main() -> Source {
    Source::Branch("main".to_owned())
}

impl Ledger for Arc<Book> {
    async fn standing(
        &self,
        space: &SpaceName,
        id: PublisherId,
    ) -> Result<Option<Standing>, Unpublished> {
        let grant = match space.as_str() {
            "games" | "starts" => Grant::Live(main()),
            "waits" => Grant::Candidates(main()),
            "pulls" => Grant::PullRequests,
            "mine" => {
                let app = "shop".parse().unwrap();
                let enrolment = Enrolment::new(app, machine::publisher());
                return Ok((id == ID).then(|| Standing::new(enrolment, 3)));
            }
            "broken" => return Err(Unpublished::unasked("no leader")),
            _ => return Ok(None),
        };
        let mut enrolment = enrolment(grant);
        if matches!(space.as_str(), "games" | "starts" | "pulls") {
            enrolment = enrolment.with_files("site".parse().unwrap());
        }
        // Nothing was installed on one yet.
        let turn = if space.as_str() == "starts" { 0 } else { 3 };
        let standing = Standing::new(enrolment, turn);
        let wanted = *self.wanted.lock();
        let standing = match wanted {
            Some(wanted) => standing.towards(wanted),
            None => standing,
        };
        Ok((id == ID).then_some(standing))
    }

    async fn publish(
        &self,
        _: &SpaceName,
        publication: Publication,
        warrant: Warrant,
    ) -> Result<Came, Unpublished> {
        self.published.lock().push((publication, warrant));
        let then = self.then.lock().take();
        let then = then.ok_or_else(|| Unpublished::unasked("contended"));
        std::mem::replace(&mut *self.comes.lock(), then)
    }

    fn catalog(&self, _: &SpaceName) -> Option<Catalog<impl Store>> {
        Some(Catalog::new(self.objects.clone()))
    }

    async fn editions(
        &self,
        _: &SpaceName,
        app: &AppName,
    ) -> Result<Option<Editions>, Unpublished> {
        let kept = self.kept.lock().clone();
        Ok(kept.filter(|_| app.as_str() == "shop"))
    }

    async fn running(
        &self,
        space: &SpaceName,
        app: &AppName,
    ) -> Result<Option<Running>, Unpublished> {
        assert_eq!(app.as_str(), "shop");
        let kept = self
            .kept
            .lock()
            .clone()
            .filter(|_| space.as_str() == "games");
        Ok(kept.map(|kept| Running::new(kept.live(), Makings::read(BUILT))))
    }
}

static PAIR: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

fn modulus() -> Vec<u8> {
    let der = PAIR.public_key().as_ref();
    let rest = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
    rest.last_chunk::<256>().unwrap().to_vec()
}

/// What a job is of that is for the pull request 12, and for one as it was
/// merged, where others are of a branch.
const PULL: &str = "pull/12/merge";
const MERGED: &str = "merged";

/// The token of a job for a push to `branch`, signed with the key called
/// `key`, whose audience is that of `ask`.
fn token(key: &str, branch: &str, ask: &Ask) -> String {
    signed(key, branch, (&ask.audience(), 0))
}

/// The same for `audience`, signed at `at`, in seconds since 1970.
fn signed(key: &str, branch: &str, (audience, at): (&str, u64)) -> String {
    let (event, reference) = match branch {
        PULL => ("pull_request", format!("refs/{PULL}")),
        MERGED => ("pull_request", "refs/heads/main".to_owned()),
        branch => ("push", format!("refs/heads/{branch}")),
    };
    let claims = json!({
        "jti": "a", "aud": audience, "iss": ISSUER,
        "ref": reference, "ref_type": "branch", "event_name": event,
        "sha": "a", "run_id": "9", "actor_id": "1",
        "repository": "octo/shop", "repository_id": "74", "repository_owner_id": "65",
        "workflow_ref": format!("octo/shop/.github/workflows/deploy.yml@{reference}"),
        "nbf": at, "iat": at, "exp": at.saturating_add(300),
    });
    let header = json!({"alg": "RS256", "kid": key});
    let [header, claims] = [header, claims].map(|part| URL_SAFE_NO_PAD.encode(part.to_string()));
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

/// The shop's `body` on its way, none of it sent yet.
fn version(body: &[u8], debut: u8) -> Vec<u8> {
    version_of("shop", body, debut)
}

/// That of `app`.
fn version_of(app: &str, body: &[u8], debut: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    put_bytes(&mut bytes, app.as_bytes()).unwrap();
    bytes.push(debut);
    Manifest::of(body).0.encode(&mut bytes).unwrap();
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes
}

fn ask(right: Right) -> Ask {
    let body = Digest::component(b"one").bytes().try_into().unwrap();
    Ask::new(ID, right, Contents::new(body, FILES), 3)
}

struct Entrance {
    intake: Intake<Arc<Book>, Arc<Site>>,
    book: Arc<Book>,
    site: Arc<Site>,
}

fn entrance() -> Entrance {
    let site = Arc::new(Site::default());
    site.keys.lock().push("one");
    let book = Arc::new(Book {
        comes: Mutex::new(Ok(placed())),
        then: Mutex::default(),
        published: Mutex::default(),
        objects: Memory::default(),
        kept: Mutex::default(),
        wanted: Mutex::default(),
    });
    Entrance {
        intake: Intake::new(Arc::clone(&book), Arc::clone(&site)),
        book,
        site,
    }
}

const fn placed() -> Came {
    Came::Recorded(Published::Installing(Installing::Installed(
        Space::founding(),
    )))
}

/// `request`, as one that comes from this machine.
fn arriving<B>(request: Request<B>) -> Request<Arriving<B>> {
    request.map(|body| Arriving::new(body, Load::from(None)))
}

impl Entrance {
    async fn answers<B>(&self, request: Request<B>) -> (u16, String)
    where
        B: Body<Data = Bytes, Error: Send> + Send + Unpin,
    {
        let response = self.intake.answer(arriving(request)).await;
        let status = response.status().as_u16();
        let of_json = response.headers()[CONTENT_TYPE] == "application/json";
        assert_eq!(of_json, status < 300);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// The answer to a job that sends `body` to `path` with `token`.
    async fn sent(&self, path: &str, token: &str, body: Vec<u8>) -> (u16, String) {
        let request = Request::post(path).header(AUTHORIZATION, format!("Bearer {token}"));
        self.answers(request.body(Full::new(Bytes::from(body))).unwrap())
            .await
    }

    /// The answer to a job whose version goes live.
    async fn put(&self, key: &str) -> (u16, String) {
        let token = token(key, "main", &ask(Right::Live));
        self.sent(&path("games", "live"), &token, version(b"one", 0))
            .await
    }
}

fn path(space: &str, right: &str) -> String {
    let files = "ab".repeat(32);
    let body = Digest::component(b"one").hex();
    format!("/_publish/{space}/{ID}?right={right}&turn=3&body={body}&files={files}")
}

fn get(path: &str) -> Request<Full<Bytes>> {
    Request::get(path).body(Full::default()).unwrap()
}

#[tokio::test]
async fn a_publisher_is_told_what_it_is_for() {
    let entrance = entrance();
    let (status, told) = entrance
        .answers(get(&format!("/_publish/games/{ID}")))
        .await;
    let told: Value = serde_json::from_str(&told).unwrap();
    let stands = json!({"app": "shop", "turn": 3, "bucket": "site"});
    assert_eq!((status, told), (200, stands));
    let waits = get(&format!("/_publish/waits/{ID}"));
    let (_, without) = entrance.answers(waits).await;
    assert!(without.contains(r#""bucket":null"#), "{without}");
    let other = PublisherId::new([8; 16]);
    for (path, answer) in [
        (format!("/_publish/games/{other}"), 404),
        (format!("/_publish/nowhere/{ID}"), 404),
        (format!("/_publish/games/{ID}/more"), 404),
        ("/_publish/games".to_owned(), 404),
        (format!("/_publish/broken/{ID}"), 503),
    ] {
        assert_eq!(entrance.answers(get(&path)).await.0, answer, "{path}");
    }
    let put = Request::put(format!("/_publish/games/{ID}"));
    let put = put.body(Full::<Bytes>::default()).unwrap();
    assert_eq!(entrance.answers(put).await.0, 405);
}

#[tokio::test]
async fn a_publisher_is_told_what_the_live_version_was_built_from() {
    let entrance = entrance();
    let [one, two, none] = [b"one", b"two", b"non"].map(|body| Digest::component(body));
    let mut kept = Editions::new(one);
    kept.take(two, Debut::Trial);
    *entrance.book.kept.lock() = Some(kept);
    let live = async |space: &str| {
        let path = format!("/_publish/{space}/{ID}/live");
        let (status, told) = entrance.answers(get(&path)).await;
        assert_eq!(status, 200, "{told}");
        serde_json::from_str::<Live>(&told).unwrap()
    };
    let games = live("games").await;
    assert_eq!(
        games.told().next(),
        Some(("turn", "3".to_owned())),
        "how often it changed"
    );
    let keeps = [one, two, none].map(|digest| games.keeps(Edition::of(digest)));
    assert_eq!(keeps, [true, true, false], "one that is tried too");
    assert_eq!(games.into_makings(), Makings::read(BUILT));
    let starts = live("starts").await;
    assert_eq!(starts.told().count(), 1, "the turn alone");
    let post = Request::post(format!("/_publish/games/{ID}/live"));
    let post = post.body(Full::<Bytes>::default()).unwrap();
    assert_eq!(entrance.answers(post).await.0, 405);
    let more = format!("/_publish/games/{ID}/live/more");
    assert_eq!(entrance.answers(get(&more)).await.0, 404);
}

#[tokio::test(start_paused = true)]
async fn a_version_that_is_being_put_in_place_is_waited_for() {
    let entrance = entrance();
    let [one, two] = [b"one", b"two"].map(|body| Digest::component(body));
    *entrance.book.kept.lock() = Some(Editions::new(one));
    *entrance.book.wanted.lock() = Some(two);
    let path = format!("/_publish/games/{ID}/live");
    let (early, why) = entrance.answers(get(&path)).await;
    assert_eq!(early, 503, "{why}");
    assert!(why.contains("still being put in place"), "{why}");
    let placed = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        *entrance.book.kept.lock() = Some(Editions::new(two));
    };
    let ((status, told), ()) = tokio::join!(entrance.answers(get(&path)), placed);
    assert_eq!(status, 200, "{told}");
    assert!(told.contains(&Edition::of(two).to_string()), "{told}");
}

#[tokio::test]
async fn a_job_puts_a_version_by_its_token() {
    for (space, right, asks, debut, says) in [
        ("games", "live", Right::Live, 0, "live"),
        ("games", "candidate", Right::Candidate, 1, "candidate"),
        ("waits", "candidate", Right::Candidate, 1, "candidate"),
    ] {
        let entrance = entrance();
        let token = token("one", "main", &ask(asks));
        let body = version(b"one", debut);
        let (status, told) = entrance.sent(&path(space, right), &token, body).await;
        assert_eq!(status, 200, "{told}");
        assert_eq!(told, json!({"done": says}).to_string());
        assert_eq!(entrance.book.published.lock().len(), 1);
    }
}

//= docs/apps.md#let-a-ci-service-publish-an-app
//# show the version of a pull request, on data of its own
#[tokio::test]
async fn a_pull_request_s_job_puts_an_app_of_its_own_and_removes_it() {
    let entrance = entrance();
    let (puts, closes) = (Right::PullRequest(12), Right::Closing(12));
    let (its, own) = (version_of("shop-pr-12", b"one", 0), version(b"one", 0));
    for (branch, right, said, body, answer) in [
        (PULL, puts, "pr-12", &its, 200),
        (PULL, puts, "pr-12", &own, 403),
        (PULL, puts, "pr-13", &its, 403),
        (PULL, Right::PullRequest(13), "pr-13", &its, 403),
        (MERGED, puts, "pr-12", &its, 403),
        ("main", puts, "pr-12", &its, 403),
        (PULL, closes, "close-12", &vec![], 200),
        (MERGED, closes, "close-12", &vec![], 200),
        ("main", closes, "close-12", &vec![], 403),
        (PULL, Right::Live, "live", &own, 403),
    ] {
        *entrance.book.comes.lock() = Ok(placed());
        let token = token("one", branch, &ask(right));
        let (status, told) = entrance
            .sent(&path("pulls", said), &token, body.clone())
            .await;
        assert_eq!(status, answer, "{branch} {said}: {told}");
        if status == 200 {
            assert_eq!(told, json!({"done": said}).to_string());
        }
    }
    assert_eq!(entrance.book.published.lock().len(), 3);
}

#[tokio::test]
async fn a_token_is_good_for_what_it_was_asked_for() {
    let entrance = entrance();
    let live = token("one", "main", &ask(Right::Live));
    let (one, two) = (version(b"one", 0), version(b"two", 0));
    let games = path("games", "live");
    let plan = to_hex(b"5% 1h");
    let mut forged = live.clone();
    let end = if forged.pop() == Some('A') { 'Q' } else { 'A' };
    forged.push(end);
    let pushed = token("one", "other", &ask(Right::Live));
    for (path, token, body, answer) in [
        (games.as_str(), "", &one, 401),
        (&games, "a.b.c", &one, 401),
        (&games, &forged, &one, 401),
        // Another branch than the publisher's.
        (&games, &pushed, &one, 403),
        // Something else than what the token was asked for.
        (&games, &live, &two, 403),
        (&games.replace("turn=3", "turn=4"), &live, &one, 403),
        (&games.replace("files=ab", "files=cd"), &live, &one, 403),
        (&path("games", "candidate"), &live, &one, 403),
        (&path("waits", "live"), &live, &one, 403),
        (&games, &live, &b"no version".to_vec(), 400),
        (&games.replace("live", "all"), &live, &one, 400),
        (&games.replace("live", "pr-"), &live, &one, 400),
        (&games.replace("live", "close-x"), &live, &one, 400),
        (&path("games", "pr-12"), &live, &one, 403),
        (&path("games", "close-12"), &live, &one, 403),
        (&games.replace("&turn=3", ""), &live, &one, 400),
        (&games.replace("turn=3", "turn=three"), &live, &one, 400),
        (&games.replace("files=ab", "files="), &live, &one, 400),
        (&games.replace("body=", "body=g"), &live, &one, 400),
        (&games.replace("body=", "files="), &live, &one, 400),
        (&format!("{games}&turn=3"), &live, &one, 400),
        (&format!("{games}&more=1"), &live, &one, 400),
        // A plan is part of what a token is asked for, and of a live version's.
        (&format!("{games}&plan={plan}"), &live, &one, 403),
        (&format!("{games}&plan=5%25"), &live, &one, 400),
        (
            &format!("{games}&plan={plan}&plan={plan}"),
            &live,
            &one,
            400,
        ),
        (
            &format!("{}&plan={plan}", path("games", "candidate")),
            &live,
            &one,
            400,
        ),
    ] {
        let failures = || Senders::here().tally(Act::Failure).all();
        let before = failures();
        let (status, why) = entrance.sent(path, token, body.clone()).await;
        assert_eq!(status, answer, "{path}: {why}");
        assert!(status != 401 || failures() > before, "it goes on record");
    }
    let none = Request::post(&games)
        .body(Full::<Bytes>::default())
        .unwrap();
    assert_eq!(entrance.answers(none).await.0, 401);
    assert_eq!(entrance.book.published.lock().len(), 0);
}

#[tokio::test]
async fn a_job_learns_what_came_of_its_version() {
    let founding = Space::founding();
    let part = Digest::component(b"one");
    let unfit = Unadmitted::Unfit("no app".to_owned());
    for (came, status, says) in [
        (
            Ok(Installing::Lacking(vec![Lacked::new(part, None)])),
            202,
            r#"{"lacking":[""#,
        ),
        (Ok(Installing::Unadmitted(founding, unfit)), 422, "no app"),
        (Ok(Installing::Unkept(founding)), 409, "no such app"),
        (
            Ok(Installing::Misfit(
                founding,
                Misfit::Unreadable(Format::new(2)),
            )),
            409,
            "the format 2",
        ),
        (Ok(Installing::Lent(founding)), 409, "for a pull request"),
        (Ok(Installing::Uninstalled(founding)), 404, "publisher"),
        (Err(Published::Struck), 403, "removed"),
        (Err(Published::Expired), 401, "no more"),
        (Err(Published::Overtaken(5)), 409, "turn 5"),
        (Err(Published::Crowded), 409, "as many"),
        (Err(Published::Occupied), 409, "another app"),
    ] {
        let entrance = entrance();
        let came = came.map_or_else(|other| other, Published::Installing);
        *entrance.book.comes.lock() = Ok(Came::Recorded(came));
        let (answered, told) = entrance.put("one").await;
        assert_eq!(answered, status, "{told}");
        assert!(told.contains(says), "{told}");
        if status == 202 {
            assert_eq!(told, format!(r#"{{"lacking":["{}"]}}"#, part.hex()));
        }
    }
    let entrance = entrance();
    *entrance.book.comes.lock() = Err(Unpublished::unasked("no leader"));
    assert_eq!(entrance.put("one").await.0, 503);
}

/// The shards of a space that take nobody's word are given what the job
/// showed, and say themselves what came of it.
#[tokio::test]
async fn a_committee_is_shown_what_the_job_brought() {
    let part = Digest::component(b"one");
    let lacking = Came::Lacking(vec![Lacked::new(part, None)]);
    let refused = Unpublished::Refused("no such publisher".to_owned());
    for (came, status, says) in [
        (Ok(Came::Placed), 200, r#"{"done":"live"}"#),
        (Ok(lacking), 202, r#"{"lacking":[""#),
        (Ok(Came::Overtaken(5)), 409, "turn 5"),
        (Err(refused), 403, "no such publisher"),
    ] {
        let entrance = entrance();
        *entrance.book.comes.lock() = came;
        let ask = ask(Right::Live);
        let token = token("one", "main", &ask);
        let (path, body) = (path("games", "live"), version(b"one", 0));
        let (answered, told) = entrance.sent(&path, &token, body).await;
        assert_eq!(answered, status, "{told}");
        assert!(told.contains(says), "{told}");
        let published = std::mem::take(&mut *entrance.book.published.lock());
        let [(publication, warrant)] = published.as_slice() else {
            panic!("{published:?}");
        };
        assert_eq!((warrant.token(), warrant.ask()), (&*token, &ask));
        assert_eq!(warrant.key(), None);
        let key = ServiceKey::new("one".to_owned(), modulus()).unwrap();
        let read = Token::read(&token).unwrap();
        let vouched = read.check(&Issuer::github(), &key).unwrap();
        assert_eq!(*publication.fingerprint(), vouched.fingerprint());
        let brought = publication.consignment().unwrap();
        assert_eq!((brought.app().as_str(), brought.body()), ("shop", part));
        assert_eq!(brought.debut(), Debut::Live);
        assert_eq!(*brought.manifest(), Manifest::of(b"one").0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_service_is_asked_for_its_keys_now_and_then() {
    let entrance = entrance();
    // Each time, for its configuration and then for its keys.
    let asked = || entrance.site.asked.lock().len();
    let put = async |key| {
        *entrance.book.comes.lock() = Ok(placed());
        entrance.put(key).await.0
    };
    assert_eq!((put("one").await, asked()), (200, 2));
    assert_eq!((put("one").await, asked()), (200, 2), "it is kept");
    assert_eq!(
        (put("two").await, asked()),
        (401, 2),
        "it was asked just now"
    );
    tokio::time::advance(AGAIN).await;
    assert_eq!((put("two").await, asked()), (401, 4));
    entrance.site.keys.lock().push("two");
    tokio::time::advance(AGAIN).await;
    assert_eq!((put("two").await, asked()), (200, 6), "a key it has since");

    // A key it no longer lists is forgotten.
    entrance.site.keys.lock().retain(|key| *key != "one");
    tokio::time::advance(FRESH.saturating_sub(Duration::from_millis(1))).await;
    assert_eq!((put("one").await, asked()), (200, 6));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!((put("one").await, asked()), (401, 8));
}

#[tokio::test(start_paused = true)]
async fn a_service_out_of_reach_vouches_for_none() {
    let entrance = entrance();
    entrance.site.keys.lock().clear();
    assert_eq!(entrance.put("one").await.0, 502);
    entrance.site.keys.lock().push("one");
    assert_eq!(entrance.put("one").await.0, 502, "it is let be a while");
    tokio::time::advance(AGAIN).await;
    assert_eq!(entrance.put("one").await.0, 200);
    // It is out of reach again: what it listed lately still goes.
    entrance.site.keys.lock().clear();
    tokio::time::advance(AGAIN).await;
    assert_eq!(entrance.put("two").await.0, 502);
    *entrance.book.comes.lock() = Ok(placed());
    assert_eq!(entrance.put("one").await.0, 200);
}

/// A body of `left` pieces of a mebibyte, after which it stalls if `stalls`.
struct Pieces(usize, End);

enum End {
    Whole,
    Stalls,
    Breaks,
}

impl Body for Pieces {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<io::Result<hyper::body::Frame<Bytes>>>> {
        use std::task::Poll;
        if let Some(left) = self.0.checked_sub(1) {
            self.0 = left;
            let piece = Bytes::from(vec![0; 1 << 20]);
            return Poll::Ready(Some(Ok(hyper::body::Frame::data(piece))));
        }
        match self.1 {
            End::Whole => Poll::Ready(None),
            End::Stalls => Poll::Pending,
            End::Breaks => Poll::Ready(Some(Err(io::Error::other("gone")))),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_ends_in_time_and_is_no_longer_than_an_app() {
    let entrance = entrance();
    let token = token("one", "main", &ask(Right::Live));
    let most = LONGEST >> 20;
    for (body, answer) in [
        (Pieces(most, End::Whole), 400),
        (Pieces(most + 1, End::Whole), 413),
        (Pieces(1, End::Stalls), 408),
        (Pieces(1, End::Breaks), 400),
    ] {
        let request = Request::post(path("games", "live"));
        let request = request.header(AUTHORIZATION, format!("bearer {token}"));
        let (status, why) = entrance.answers(request.body(body).unwrap()).await;
        assert_eq!(status, answer, "{why}");
    }
}

/// Where a server answers one request with `answer`.
fn serves(answer: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/keys", listener.local_addr().unwrap());
    let _serving = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let head = lines.map_while(|line| line.ok().filter(|line| !line.is_empty()));
        head.for_each(drop);
        stream.write_all(answer.as_bytes()).unwrap();
    });
    url
}

#[tokio::test]
async fn a_page_is_what_its_server_gives_for_it() {
    let web = Web::new().unwrap();
    let gives = serves("HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello");
    assert_eq!(web.page(gives).await.unwrap(), b"hello");
    let lacks = serves("HTTP/1.1 404 No\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello");
    let refused = web.page(lacks).await.unwrap_err().to_string();
    assert_eq!(refused, "it answered 404 Not Found");
}

#[tokio::test(start_paused = true)]
async fn a_member_reads_the_list_of_a_service_every_few_minutes() {
    let site = entrance().site;
    let keys = Keys::listed_in(Arc::clone(&site));
    let github = Issuer::github();
    let asked = || site.asked.lock().len();
    let current = async || {
        let listed = keys.current(&github).await.ok()?;
        Some(listed.iter().map(|key| key.id().to_owned()).collect())
    };
    let one: Option<Vec<_>> = Some(vec!["one".to_owned()]);
    assert_eq!((current().await, asked()), (one.clone(), 2));
    *site.keys.lock() = vec!["two"];
    tokio::time::advance(FRESH.saturating_sub(AGAIN)).await;
    assert_eq!((current().await, asked()), (one, 2), "it is kept");
    tokio::time::advance(AGAIN).await;
    let two = Some(vec!["two".to_owned()]);
    assert_eq!((current().await, asked()), (two, 4));
    site.keys.lock().clear();
    tokio::time::advance(FRESH).await;
    assert_eq!((current().await, asked()), (None, 5));
    assert_eq!(
        (current().await, asked()),
        (None, 5),
        "it was asked just now"
    );
}
