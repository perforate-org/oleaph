//! Versions with files, from the folder a build left to the bucket.

use std::path::Path;

use oleaph_deploy::{Bucket, Built, Contents as List, Families};
use oleaph_jobs::Errand;
use oleaph_objects::{Listing, Store};
use oleaph_storage::{Debut, Edition};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use super::*;

const NODE: &str = "https://db.example";
const SERVICE: &str = "https://run.example/token";

/// The way from a job to the node and to GitHub.
pub(super) struct Wire<'a> {
    entrance: &'a Entrance,
    /// What the job is of.
    of: &'static str,
    /// When the tokens were signed that GitHub is still to give out, the last
    /// one first: it signs the others now.
    signed: Mutex<Vec<u64>>,
    /// What was asked of whom.
    asked: Mutex<Vec<String>>,
}

impl<'a> Wire<'a> {
    pub(super) fn of(entrance: &'a Entrance) -> Self {
        Self {
            entrance,
            of: "main",
            signed: Mutex::default(),
            asked: Mutex::default(),
        }
    }

    /// How often a request that starts with `what` was sent.
    fn count(&self, what: &str) -> usize {
        let asked = self.asked.lock();
        asked.iter().filter(|asked| asked.starts_with(what)).count()
    }
}

impl Line for &Wire<'_> {
    async fn send(&self, request: Request<Bytes>) -> io::Result<Response<Vec<u8>>> {
        let url = request.uri().to_string();
        self.asked
            .lock()
            .push(format!("{} {url}", request.method()));
        if let Some(audience) = url.strip_prefix(&format!("{SERVICE}?audience=")) {
            assert_eq!(request.headers()[AUTHORIZATION], "Bearer hush");
            let at = self.signed.lock().pop().unwrap_or_else(now);
            let token = signed("one", self.of, (&audience.replace("%3A", ":"), at));
            let told = json!({"value": token}).to_string();
            return Ok(Response::new(told.into_bytes()));
        }
        assert!(url.starts_with(NODE), "{url}");
        let mut to_node = request.map(Full::new);
        let path = to_node.uri().path_and_query().unwrap().as_str().parse();
        *to_node.uri_mut() = path.unwrap();
        let answer = self.entrance.intake.answer(arriving(to_node)).await;
        let (parts, body) = answer.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        Ok(Response::from_parts(parts, body))
    }
}

/// Now, in seconds since 1970.
pub(super) fn now() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap().as_secs()
}

fn name(body: &str) -> String {
    format!("{}.js", to_hex(&Sha256::digest(body)))
}

/// What a build left: the app `app`, and its one file, `script`, for `bucket`.
pub(super) fn build(app: &str, script: &str, bucket: &str) -> (TempDir, Built) {
    let folder = TempDir::new().unwrap();
    let put = |at: &Path, body: &str| std::fs::write(folder.path().join(at), body).unwrap();
    std::fs::create_dir_all(folder.path().join("files")).unwrap();
    put(Path::new("app.wasm"), app);
    put(&Path::new("files").join(name(script)), script);
    let families = json!({"page": [name(script)]});
    let manifest = json!({"format": 1, "bucket": bucket, "families": families});
    put(Path::new("app.json"), &manifest.to_string());
    let built = Built::open(folder.path()).unwrap();
    (folder, built)
}

/// A file of a page that says `says`, and much that all of them say.
fn script(says: &str) -> String {
    let all = (0..200_u32).map(|number| format!("n({});", number.pow(3)));
    all.chain([says.to_owned()]).collect()
}

fn errand() -> Pass {
    let errand = Errand::new(SERVICE.to_owned(), "hush".to_owned());
    Pass::Errand(errand.unwrap())
}

pub(super) fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// The job of [`ID`] in `space`, over `wire`.
pub(super) fn job<'a>(wire: &'a Wire<'a>, space: &str) -> Courier<&'a Wire<'a>> {
    Courier::over(wire, &format!("{NODE}/"), &space.parse().unwrap(), ID)
}

/// The keys of the bucket.
async fn keys(entrance: &Entrance) -> Vec<String> {
    let catalog = Catalog::new(entrance.book.objects.clone());
    let listed = catalog.list(&"site".parse().unwrap(), Listing::all()).await;
    let listed = listed.unwrap();
    listed
        .objects()
        .iter()
        .map(|(key, _)| key.to_string())
        .collect()
}

#[tokio::test]
async fn a_job_puts_a_version_with_its_files() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let (app, courier) = (shop(), job(&wire, "games"));
    let put = async |(_, built): &(TempDir, Built), right| {
        let done = courier.put(built, (&app, right), errand()).await.unwrap();
        assert_eq!(done.removed, 0, "the node tidies up");
        (done.edition.to_string(), done.files)
    };
    let (old, new) = (script("let a = 1"), script("let a = 2"));
    // The cluster lacks the one part of the body at first.
    let part = Digest::component(b"one");
    *entrance.book.comes.lock() = Ok(Came::Recorded(Published::Installing(Installing::Lacking(
        vec![Lacked::new(part, None)],
    ))));
    *entrance.book.then.lock() = Some(placed());
    let (edition, files) = put(&build("one", &old, "site"), Right::Live.into()).await;
    assert_eq!((files.sent, files.there), (1, 0));
    assert_eq!(edition, Edition::of(part).to_string());
    assert_eq!(entrance.book.published.lock().len(), 2);
    assert_eq!(wire.count(&format!("GET {SERVICE}")), 1, "one token does");
    let first = name(&old);
    let there = keys(&entrance).await;
    assert!(there.contains(&first) && there.contains(&format!("{first}.br")));

    // The next one is told by what changed since, and is only to be tried.
    *entrance.book.kept.lock() = Some(Editions::new(part));
    *entrance.book.comes.lock() = Ok(placed());
    let next = build("two", &new, "site");
    let (_, next_files) = put(&next, Right::Candidate.into()).await;
    assert_eq!((next_files.sent, next_files.since), (1, 1));
    let changed = format!("{}.{}.dcz", name(&new), first.trim_end_matches(".js"));
    assert!(keys(&entrance).await.contains(&changed));

    // What is there is not sent again.
    let sent = wire.count("PUT ");
    *entrance.book.comes.lock() = Ok(placed());
    let (_, same_files) = put(&next, Right::Live.into()).await;
    assert_eq!(same_files.there, 1);
    assert_eq!(wire.count("PUT "), sent);

    // One that some people get first comes as one to be tried.
    *entrance.book.comes.lock() = Ok(placed());
    let plan: Plan = "5% 1h, 50% 1h".parse().unwrap();
    let _slow = put(&next, Wanted::live(Spread::Gradually(plan.clone()))).await;
    let plans: Vec<_> = {
        let published = entrance.book.published.lock();
        published
            .iter()
            .map(|(one, _)| one.plan().cloned())
            .collect()
    };
    assert_eq!(plans.last(), Some(&Some(plan)));
    assert!(plans.iter().rev().skip(1).all(Option::is_none), "{plans:?}");

    // One with no way back says the format that it leaves.
    *entrance.book.comes.lock() = Ok(placed());
    let _one_way = put(&next, Wanted::live(Spread::Leaving(Format::new(4)))).await;
    let leaves = format!("{:?}", Debut::Leaving(Format::new(4)));
    let said: Vec<_> = {
        let published = entrance.book.published.lock();
        let one = |one| format!("{one:?}").contains(&leaves);
        published.iter().map(one).collect()
    };
    assert_eq!(said.last(), Some(&true));
    assert!(!said.iter().rev().skip(1).any(|leaving| *leaving));
}

#[tokio::test]
async fn everybody_gets_the_first_version_a_job_puts_at_once() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let gradually = Wanted::live(Spread::Gradually("5% 1h, 50% 1h".parse().unwrap()));
    let first = build("one", &script("let a = 1"), "site");
    let (app, courier) = (shop(), job(&wire, "starts"));
    let put = courier.put(&first.1, (&app, gradually), errand());
    let _done = put.await.unwrap();
    let published = std::mem::take(&mut *entrance.book.published.lock());
    let plans: Vec<_> = published.iter().map(|(one, _)| one.plan()).collect();
    assert_eq!(plans, [None], "none before it is there for the others");
}

/// The bucket that the versions have their files in.
async fn bucket_of(entrance: &Entrance) -> Bucket<impl Store> {
    let catalog = Catalog::new(entrance.book.objects.clone());
    let opened = Bucket::open(catalog, "site".parse().unwrap()).await;
    opened.unwrap()
}

/// How many files of `app` were removed a day from now, which are those that
/// the node knew by now to be of no version kept.
async fn removed(entrance: &Entrance, app: &str) -> usize {
    let later = SystemTime::now().checked_add(Duration::from_secs(24 * 60 * 60));
    let bucket = bucket_of(entrance).await;
    let removed = bucket.leave(&app.parse().unwrap(), later.unwrap()).await;
    removed.unwrap()
}

#[tokio::test]
async fn a_job_keeps_the_files_of_the_apps_that_it_knows_nothing_of() {
    let entrance = entrance();
    let mut wire = Wire::of(&entrance);
    let (_other_folder, other) = build("three", "other", "site");
    let now = SystemTime::now();
    let edition = Edition::of(other.digest().unwrap());
    let list = serde_json::from_slice(&other.list().unwrap()).unwrap();
    let bucket = bucket_of(&entrance).await;
    let blog = "blog".parse().unwrap();
    bucket.record(&blog, edition, &list, now).await.unwrap();
    let its = name("other").parse().unwrap();
    bucket.keep(&its, b"other".to_vec()).await.unwrap();
    let (_own_folder, built) = build("one", "own", "site");
    let own = job(&wire, "games")
        .put(&built, (&shop(), Right::Live.into()), errand())
        .await;
    assert!(own.is_ok(), "{own:?}");
    wire.of = PULL;
    let (_pull_folder, tried) = build("two", "tried", "site");
    *entrance.book.comes.lock() = Ok(placed());
    let right = Right::PullRequest(12);
    let pull = job(&wire, "pulls")
        .put(&tried, (&shop(), right.into()), errand())
        .await;
    assert!(pull.is_ok(), "{pull:?}");
    for app in ["blog", "shop-pr-12"] {
        assert_eq!(removed(&entrance, app).await, 0, "{app}");
    }
}

#[tokio::test]
async fn a_pull_request_s_app_has_files_until_it_closes() {
    let entrance = entrance();
    let mut wire = Wire::of(&entrance);
    let (_own_folder, built) = build("one", "own", "site");
    *entrance.book.kept.lock() = Some(Editions::new(Digest::component(b"one")));
    let own = job(&wire, "games")
        .put(&built, (&shop(), Right::Live.into()), errand())
        .await;
    assert!(own.is_ok(), "{own:?}");
    wire.of = PULL;
    let pull = job(&wire, "pulls");
    let (_pull_folder, tried) = build("two", "tried", "site");
    let right = Right::PullRequest(12);
    *entrance.book.comes.lock() = Ok(placed());
    let done = pull
        .put(&tried, (&shop(), right.into()), errand())
        .await
        .unwrap();
    assert_eq!(done.files.sent, 1);
    let recorded = |keys: Vec<String>, app| {
        let under = format!("versions/{app}/");
        keys.iter().filter(|key| key.starts_with(&under)).count()
    };
    assert_eq!(recorded(keys(&entrance).await, "shop"), 1);
    assert_eq!(recorded(keys(&entrance).await, "shop-pr-12"), 1);

    *entrance.book.comes.lock() = Ok(placed());
    pull.close(12, errand()).await.unwrap();
    assert_eq!(
        wire.count(&format!("POST {NODE}/_publish/pulls/{ID}?right=close-12")),
        1
    );
    let at = |ask: Ask| Pass::Token(signed("one", MERGED, (&ask.audience(), now())));
    *entrance.book.comes.lock() = Ok(placed());
    pull.close(12, at(pull.ask_to_close(12))).await.unwrap();
    let refused = pull.close(13, errand()).await.unwrap_err().to_string();
    assert!(refused.contains("403"), "{refused}");
    // The next version of any finds that the space has it no more.
    wire.of = "main";
    *entrance.book.comes.lock() = Ok(placed());
    let again = job(&wire, "games")
        .put(&built, (&shop(), Right::Live.into()), errand())
        .await;
    assert!(again.is_ok(), "{again:?}");
    let gone = removed(&entrance, "shop-pr-12").await;
    assert_eq!(gone, 1, "it was known to be gone for a day");
    assert_eq!(recorded(keys(&entrance).await, "shop"), 1);
    assert_eq!(recorded(keys(&entrance).await, "shop-pr-12"), 0);
}

#[tokio::test]
async fn a_job_gets_another_token_when_one_ran_out() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let (app, courier) = (shop(), job(&wire, "games"));
    let (_folder, built) = build("one", &script("a"), "site");
    let put = async |pass| match courier.put(&built, (&app, Right::Live.into()), pass).await {
        Ok(_) => (200, String::new()),
        Err(Unsent::Refused("the node", status, why)) => (status.as_u16(), why),
        Err(other) => panic!("{other}"),
    };
    let asked = || wire.count(&format!("GET {SERVICE}"));
    let no_more = (401, "the token holds no more".to_owned());
    wire.signed.lock().push(0);
    assert_eq!((put(errand()).await.0, asked()), (200, 2));
    // It does not ask for ever, and one made before cannot be made again.
    wire.signed.lock().extend([0, 0]);
    assert_eq!((put(errand()).await, asked()), (no_more.clone(), 4));
    let ask = courier.ask(&built, &app, Right::Live.into()).await.unwrap();
    let made = |at| Pass::Token(signed("one", "main", (&ask.audience(), at)));
    assert_eq!(put(made(0)).await, no_more);
    *entrance.book.comes.lock() = Ok(placed());
    assert_eq!((put(made(now())).await.0, asked()), (200, 4));
}

#[tokio::test]
async fn a_job_learns_early_that_it_is_not_for_that() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let (_folder, site) = build("one", "a", "site");
    let (_other_folder, elsewhere) = build("one", "a", "other");
    let (shop, blog) = (shop(), "blog".parse().unwrap());
    for (space, built, app, says) in [
        ("games", &site, &blog, "the publisher is of the app shop"),
        ("games", &elsewhere, &shop, "for the bucket other"),
        ("waits", &site, &shop, "for the bucket site"),
        ("nowhere", &site, &shop, "the node answered 404"),
    ] {
        let courier = job(&wire, space);
        let put = courier.put(built, (app, Right::Live.into()), errand());
        let why = put.await.unwrap_err().to_string();
        assert!(why.contains(says), "{why}");
    }
    assert_eq!(wire.count(&format!("GET {SERVICE}")), 0);
    assert!(entrance.book.published.lock().is_empty());
}

#[tokio::test]
async fn a_job_reads_what_the_node_at_its_address_answers() {
    let (_folder, built) = build("one", "a", "site");
    let none = "HTTP/1.1 404 No\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello";
    let courier = Courier::new(&serves(none), &"games".parse().unwrap(), ID).unwrap();
    let ask = courier.ask(&built, &shop(), Right::Live.into()).await;
    let why = ask.unwrap_err().to_string();
    assert_eq!(why, "the node answered 404 Not Found: hello");
}

/// What a job asks for that brings the list of `names`, and the list.
fn listing(names: &[&str]) -> (Wish, Vec<u8>) {
    let names = names.iter().map(|name| name.parse().unwrap()).collect();
    let list = serde_json::to_vec(&List::new(names, Families::new()).unwrap()).unwrap();
    let body = Digest::component(b"one").bytes().try_into().unwrap();
    let contents = Contents::new(body, Sha256::digest(&list).into());
    let wish = Wish {
        right: Right::Candidate,
        turn: 3,
        contents,
        plan: None,
    };
    (wish, list)
}

//= docs/apps.md#show-a-pull-request
//# The node keeps a file only if it is what its name says
#[tokio::test]
async fn the_entrance_takes_no_file_that_is_not_what_it_says() {
    let entrance = entrance();
    let one = name("one");
    let (wish, list) = listing(&[&one]);
    let token = signed("one", "main", (&wish.ask(ID).audience(), now()));
    let bearer = format!("Bearer {token}");
    let asks = async |method: Method, (space, path): (&str, &str), body: &[u8]| {
        let url = format!("/_publish/{space}/{ID}/files{path}?{}", wish.query());
        let request = Request::builder().method(method).uri(url);
        let request = request.header(AUTHORIZATION, &bearer);
        let body = Full::new(Bytes::copy_from_slice(body));
        let response = entrance
            .intake
            .answer(arriving(request.body(body).unwrap()))
            .await;
        let status = response.status().as_u16();
        (
            status,
            response.into_body().collect().await.unwrap().to_bytes(),
        )
    };
    let (key, br) = (format!("/{one}"), format!("/{one}.br"));
    for (method, at, body, answer) in [
        (Method::POST, ("games", ""), b"[]".as_slice(), 403),
        (Method::PUT, ("games", &br), b"one", 409),
        (Method::PUT, ("games", &key), b"two", 422),
        (Method::PUT, ("games", "/versions/shop/a.json"), b"{}", 422),
        (Method::GET, ("games", &key), b"", 404),
        (Method::GET, ("games", "/versions/shop/a.json"), b"", 405),
        (Method::DELETE, ("games", &key), b"", 405),
        (Method::PUT, ("games", ""), b"", 405),
        // It was given no bucket.
        (Method::POST, ("waits", ""), &list, 403),
        (Method::POST, ("games", ""), &list, 200),
        (Method::PUT, ("games", &key), b"one", 200),
        (Method::PUT, ("games", &br), b"one", 422),
    ] {
        let told = asks(method.clone(), at, body).await;
        assert_eq!(told.0, answer, "{method} {at:?}: {:?}", told.1);
    }
    assert_eq!(&asks(Method::GET, ("games", &key), b"").await.1[..], b"one");
    let (_, told) = asks(Method::POST, ("games", ""), &list).await;
    let told: Value = serde_json::from_slice(&told).unwrap();
    assert_eq!(told, json!({"there": [one], "before": [{}]}));
    assert!(keys(&entrance).await.contains(&one));
}

#[tokio::test]
async fn a_list_of_files_reads_or_is_refused() {
    let entrance = entrance();
    let list = b"no list";
    let (mut wish, _) = listing(&[]);
    wish.contents = Contents::new(*wish.contents.body(), Sha256::digest(list).into());
    let token = signed("one", "main", (&wish.ask(ID).audience(), now()));
    let path = format!("/_publish/games/{ID}/files?{}", wish.query());
    let (status, _) = entrance.sent(&path, &token, list.to_vec()).await;
    assert_eq!(status, 400);
}

#[test]
fn a_token_is_not_told_to_the_log() {
    assert_eq!(
        format!("{:?}", Pass::Token("a.b.c".to_owned())),
        "Token(..)"
    );
    assert!(!format!("{:?}", errand()).contains("hush"));
}

#[test]
fn a_job_shows_what_its_service_gave_it() {
    let with = |given: &[(&str, &str)]| {
        Pass::told(|name| {
            let found = given.iter().find(|(given, _)| *given == name);
            found.map(|(_, said)| (*said).to_owned())
        })
    };
    let url = ("ACTIONS_ID_TOKEN_REQUEST_URL", SERVICE);
    let secret = ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "hush");
    let made = Some(Pass::Token("a.b.c".to_owned()));
    assert_eq!(with(&[url, secret]), Some(errand()));
    assert_eq!(with(&[url, secret, ("OLEAPH_TOKEN", "a.b.c")]), made);
    assert_eq!(with(&[url, secret, ("OLEAPH_TOKEN", "")]), Some(errand()));
    assert_eq!(with(&[url]), None);
    assert_eq!(with(&[]), None);
}
