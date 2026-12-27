//! The scenarios of `specs/pages/pages.qnt`, and what a page kept says.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, StatusCode};
use oleaph_client::{Answered, Error, Hit, Quality, Search};
use oleaph_coding::Packed;
use oleaph_crypto::Principal;
use oleaph_query::json::Request as Query;
use oleaph_shard::NamespaceId;
use oleaph_storage::{
    AppName, CDN_CACHE_CONTROL, Call, DRAWN_BY, Digest, Header, Incoming, Interpreted, KEPT_WHILE,
    Response, drawn_by,
};
use parking_lot::Mutex;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::shelf::{SLOT, Shelf};
use super::slot::Slot;
use super::{Address, Pages};
use crate::answer::Answer;
use crate::asked::Visit;
use crate::tests::Kept;
use crate::{Apps, Door, Standing, Witness};

const GAMES: NamespaceId = NamespaceId::new(7);

/// An app that draws a page of its price.
struct Shop {
    state: Mutex<State>,
    /// Lets the page be drawn, and checked, so many times.
    draws: Semaphore,
    checks: Semaphore,
}

struct State {
    keys: BTreeMap<Vec<u8>, Vec<u8>>,
    version: u8,
    /// What it says of how its page may be kept.
    says: Vec<(&'static str, String)>,
    status: u16,
    /// What its page ends with.
    more: String,
    /// The headers it was asked with, each time.
    asked: Vec<BTreeMap<String, String>>,
    checked: usize,
}

/// Lets anything happen as often as it comes.
const FREELY: usize = 1 << 20;

/// What it says of a page of the price `price`.
fn while_price(price: &str) -> (&'static str, String) {
    let encoded = |text: &str| URL_SAFE_NO_PAD.encode(text);
    let held = format!("{}={}, {}", encoded("price"), encoded(price), encoded("no"));
    (KEPT_WHILE, held)
}

impl Shop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                keys: BTreeMap::from([(b"app/shop/price".to_vec(), b"5".to_vec())]),
                version: 1,
                says: vec![while_price("5")],
                status: 200,
                more: String::new(),
                asked: Vec::new(),
                checked: 0,
            }),
            draws: Semaphore::new(FREELY),
            checks: Semaphore::new(FREELY),
        })
    }

    /// Changes the price, and with it what the page is kept while.
    fn charge(&self, price: &str) {
        let mut state = self.state.lock();
        let key = b"app/shop/price".to_vec();
        let _before = state.keys.insert(key, price.as_bytes().to_vec());
        for (name, says) in &mut state.says {
            if *name == KEPT_WHILE {
                *says = while_price(price).1;
            }
        }
    }

    fn say(&self, says: &[(&'static str, &str)]) {
        let says = says.iter();
        self.state.lock().says = says
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect();
    }

    fn install(&self, version: u8) {
        self.state.lock().version = version;
    }

    fn respond(&self, status: u16) {
        self.state.lock().status = status;
    }

    /// How often it drew the page, and how often one was checked.
    fn counts(&self) -> (usize, usize) {
        let state = self.state.lock();
        (state.asked.len(), state.checked)
    }

    /// Nothing `of` it goes on until it is let.
    fn hold(of: &Semaphore) {
        let _forgotten = of.forget_permits(FREELY);
    }
}

impl State {
    fn digest(&self) -> Digest {
        Digest::component(&[self.version])
    }

    /// The price, and which version drew it for whom.
    fn page(&self) -> String {
        let price = self.keys.get(b"app/shop/price".as_slice());
        let price = String::from_utf8(price.cloned().unwrap_or_default()).unwrap();
        let asked = self.asked.last();
        let who = asked.and_then(|asked| asked.get("cookie")).cloned();
        let who = who.unwrap_or_else(|| "all".to_owned());
        format!("{price} by {} for {who}{}", self.version, self.more)
    }
}

impl Apps for Shop {
    type Objects<'apps> = Kept;

    fn objects(&self, _namespace: NamespaceId) -> Kept {
        Kept::default()
    }

    fn witness(&self, _namespace: NamespaceId) -> Witness {
        Witness::Node
    }

    async fn namespace(&self, _name: &str) -> Option<NamespaceId> {
        Some(GAMES)
    }

    async fn standing(
        &self,
        namespace: NamespaceId,
        app: &AppName,
        keys: Vec<Vec<u8>>,
    ) -> Result<Standing, Error> {
        assert_eq!((namespace, app.as_str()), (GAMES, "shop"));
        let told = {
            let mut state = self.state.lock();
            state.checked = state.checked.saturating_add(1);
            let values = keys.iter().map(|key| state.keys.get(key).cloned());
            Standing::new(state.digest(), values.collect())
        };
        self.checks.acquire().await.unwrap().forget();
        Ok(told)
    }

    async fn call(&self, namespace: NamespaceId, call: Call) -> Result<Interpreted, Error> {
        assert_eq!(namespace, GAMES);
        let request = Incoming::try_from(call.args().first().unwrap().as_slice()).unwrap();
        let (_, target, headers, _) = request.into_parts();
        assert_eq!(&*target, "/items?of=now");
        let response = {
            let mut state = self.state.lock();
            let text = |value| String::from_utf8(value).unwrap();
            state.asked.push(
                headers
                    .into_iter()
                    .map(|(name, value)| (name.into(), text(value)))
                    .collect(),
            );
            let mut says: Vec<Header> = state
                .says
                .iter()
                .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()))
                .collect();
            says.push((DRAWN_BY.into(), drawn_by(state.digest()).into_bytes()));
            says.push(("content-type".into(), b"text/html".to_vec()));
            Response::new(state.status, says, state.page().into_bytes())
        };
        self.draws.acquire().await.unwrap().forget();
        Ok(Interpreted::Replied(Vec::try_from(&response).unwrap()))
    }

    async fn search(
        &self,
        _namespace: NamespaceId,
        _search: Search,
        _quality: Quality,
    ) -> Result<Vec<Hit>, Error> {
        Err(Error::Unanswered)
    }

    async fn ask(
        &self,
        _namespace: NamespaceId,
        _question: String,
        _quality: Quality,
    ) -> Result<Answered, Error> {
        Err(Error::Unanswered)
    }

    fn is_open(&self, _namespace: NamespaceId, _door: Door) -> bool {
        false
    }

    async fn query(
        &self,
        _namespace: NamespaceId,
        _caller: Option<&Principal>,
        _query: Query,
    ) -> Result<oleaph_query::Answer, oleaph_query::Unanswered> {
        Err(oleaph_query::Error::Client(Error::Unanswered).into())
    }
}

/// The visit of the page of `/games/shop/items?of=now`.
fn visit() -> Visit {
    Visit::of(&"/games/shop/items?of=now".parse().unwrap()).unwrap()
}

fn headers(headers: &[(&'static str, &str)]) -> HeaderMap {
    let header = |(name, value): &(&'static str, &str)| {
        let value = HeaderValue::from_str(value).unwrap();
        (HeaderName::from_static(name), value)
    };
    headers.iter().map(header).collect()
}

/// A page as a visitor got it: its status, its `Cache-Status` and its body.
type Got = (u16, String, String);

/// An answer's status, headers and body.
fn parts(answer: Answer) -> (StatusCode, BTreeMap<String, String>, String) {
    let (status, headers, body) = answer.into_visited().unwrap();
    let text = |value: Vec<u8>| String::from_utf8(value).unwrap();
    let headers = headers.into_iter();
    let headers = headers.map(|(name, value)| (name.into(), text(value)));
    (status, headers.collect(), text(body.to_vec()))
}

/// The answer `pages` give a visitor who sends `sent`. One that would never
/// come fails the test at once: its time is up as soon as nothing goes on.
async fn answer(pages: &Arc<Pages>, shop: &Arc<Shop>, sent: &[(&'static str, &str)]) -> Answer {
    let sent = headers(sent);
    let visit = visit();
    let address = Address::of((GAMES, &visit), &Method::GET, &sent).unwrap();
    let own = async {
        let call = visit.call(&Method::GET, &sent, Vec::new()).unwrap();
        Answer::visited(shop.call(GAMES, call).await)
    };
    let answer = pages.answer(shop, (address, &sent), own);
    timeout(Duration::from_secs(60), answer).await.unwrap()
}

/// What a visitor who sends `sent` gets.
async fn get(pages: &Arc<Pages>, shop: &Arc<Shop>, sent: &[(&'static str, &str)]) -> Got {
    let (status, mut headers, body) = parts(answer(pages, shop, sent).await);
    let served = headers.remove("cache-status").unwrap_or_default();
    (status.as_u16(), served, body)
}

/// A visitor who sends nothing comes, apart from this one.
fn come(pages: &Arc<Pages>, shop: &Arc<Shop>) -> JoinHandle<Got> {
    let (pages, shop) = (Arc::clone(pages), Arc::clone(shop));
    tokio::spawn(async move { get(&pages, &shop, &[]).await })
}

/// All goes on until it waits.
async fn settle() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

/// Pages that keep the shop's, which has drawn it twice: for the first
/// visitor, and to keep.
async fn kept() -> (Arc<Pages>, Arc<Shop>) {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    let _own = get(&pages, &shop, &[]).await;
    settle().await;
    assert_eq!(shop.counts(), (2, 0));
    (pages, shop)
}

fn got(served: &str, body: &str) -> Got {
    (200, served.to_owned(), body.to_owned())
}

const HIT: &str = "oleaph; hit";
const STALE: &str = "oleaph; hit; detail=stale";
const RENEWED: &str = "oleaph; fwd=stale; stored";
const FIRST: &str = "oleaph; fwd=uri-miss; stored";
const OWN: &str = "oleaph; fwd=uri-miss";

#[tokio::test(start_paused = true)]
async fn a_page_kept_is_served_until_what_it_shows_changes() {
    let (pages, shop) = kept().await;
    assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "5 by 1 for all"));
    assert_eq!(shop.counts(), (2, 1));
    shop.charge("6");
    assert_eq!(
        get(&pages, &shop, &[]).await,
        got(RENEWED, "6 by 1 for all")
    );
    assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "6 by 1 for all"));
    shop.install(2);
    assert_eq!(
        get(&pages, &shop, &[]).await,
        got(RENEWED, "6 by 2 for all")
    );
    // A key it named as absent is there.
    let key = b"app/shop/no".to_vec();
    let _none = shop.state.lock().keys.insert(key, Vec::new());
    let (_, served, _) = get(&pages, &shop, &[]).await;
    assert_eq!(served, RENEWED);
}

#[tokio::test(start_paused = true)]
async fn a_page_kept_shows_nothing_of_who_asked_first() {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    let sent = [
        ("host", "shop.example"),
        ("cookie", "ann"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-host", "evil.example"),
    ];
    assert_eq!(get(&pages, &shop, &sent).await, got(OWN, "5 by 1 for ann"));
    settle().await;
    let asked = shop.state.lock().asked.last().cloned().unwrap();
    let expected = [
        ("host", "shop.example"),
        ("x-forwarded-prefix", "/games/shop"),
        ("x-forwarded-proto", "https"),
    ];
    let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(asked, BTreeMap::from(expected));
    let other = [("host", "shop.example"), ("x-forwarded-proto", "https")];
    assert_eq!(get(&pages, &shop, &other).await, got(HIT, "5 by 1 for all"));
    // One of another origin is another page.
    for origin in [
        [("host", "other.example"), ("x-forwarded-proto", "https")],
        [("host", "shop.example"), ("x-forwarded-proto", "http")],
    ] {
        assert_eq!(get(&pages, &shop, &origin).await.1, FIRST);
    }
}

#[test]
fn only_a_get_that_does_not_say_who_asks_is_for_a_page() {
    let of = |method, sent: &[(&'static str, &str)]| {
        Address::of((GAMES, &visit()), &method, &headers(sent))
    };
    assert!(of(Method::GET, &[("cookie", "ann")]).is_some());
    assert_eq!(of(Method::HEAD, &[]), None);
    assert_eq!(of(Method::POST, &[]), None);
    assert_eq!(of(Method::GET, &[("authorization", "Bearer x")]), None);
    // A scheme that is none is not taken for one.
    let odd = of(Method::GET, &[("x-forwarded-proto", "gopher")]);
    assert_eq!(odd, of(Method::GET, &[]));
    // It takes room for the path and the query, and for the origin.
    let named = of(Method::GET, &[("host", "a.example")]).unwrap();
    assert_eq!(named.size(), "/items?of=now".len() + "a.example".len());
}

#[tokio::test(start_paused = true)]
async fn views_that_come_together_share_a_check_and_a_drawing() {
    let (pages, shop) = kept().await;
    shop.charge("6");
    let views: Vec<_> = (0..5).map(|_| come(&pages, &shop)).collect();
    for view in views {
        assert_eq!(view.await.unwrap(), got(RENEWED, "6 by 1 for all"));
    }
    assert_eq!(shop.counts(), (3, 1));
}

#[tokio::test(start_paused = true)]
async fn a_view_takes_no_part_in_a_check_that_began_before_it_came() {
    let (pages, shop) = kept().await;
    Shop::hold(&shop.checks);
    let first = come(&pages, &shop);
    settle().await;
    shop.charge("6");
    let second = come(&pages, &shop);
    settle().await;
    assert_eq!(shop.counts(), (2, 1));
    shop.checks.add_permits(FREELY);
    assert_eq!(first.await.unwrap(), got(HIT, "5 by 1 for all"));
    assert_eq!(second.await.unwrap(), got(RENEWED, "6 by 1 for all"));
    assert_eq!(shop.counts(), (3, 2));
}

#[tokio::test(start_paused = true)]
async fn a_view_takes_no_part_in_a_drawing_that_began_before_it_came() {
    let (pages, shop) = kept().await;
    shop.charge("6");
    Shop::hold(&shop.draws);
    let first = come(&pages, &shop);
    settle().await;
    shop.charge("7");
    let second = come(&pages, &shop);
    settle().await;
    assert_eq!(shop.counts(), (3, 2));
    shop.draws.add_permits(FREELY);
    assert_eq!(first.await.unwrap(), got(RENEWED, "6 by 1 for all"));
    assert_eq!(second.await.unwrap(), got(RENEWED, "7 by 1 for all"));
}

#[tokio::test(start_paused = true)]
async fn a_view_that_comes_during_a_drawing_is_served_what_it_left_if_that_holds() {
    let (pages, shop) = kept().await;
    shop.charge("6");
    Shop::hold(&shop.draws);
    let first = come(&pages, &shop);
    settle().await;
    let second = come(&pages, &shop);
    settle().await;
    shop.draws.add_permits(FREELY);
    assert_eq!(first.await.unwrap(), got(RENEWED, "6 by 1 for all"));
    assert_eq!(second.await.unwrap(), got(HIT, "6 by 1 for all"));
    assert_eq!(shop.counts(), (3, 3));
}

/// Pages the first visitor of which was answered, while the page to keep is
/// still to be drawn, and one more visitor comes and waits for it.
async fn waited(says_later: Option<&[(&'static str, &str)]>) -> (Arc<Shop>, Got) {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    Shop::hold(&shop.draws);
    shop.draws.add_permits(1);
    let own = get(&pages, &shop, &[("cookie", "ann")]).await;
    assert_eq!(own, got(OWN, "5 by 1 for ann"));
    if let Some(says) = says_later {
        shop.say(says);
    }
    let waits = come(&pages, &shop);
    settle().await;
    assert_eq!(shop.counts(), (2, 0));
    shop.draws.add_permits(FREELY);
    let got = waits.await.unwrap();
    (shop, got)
}

#[tokio::test(start_paused = true)]
async fn a_view_that_waited_in_vain_for_a_page_to_keep_gets_its_own() {
    let (shop, served) = waited(Some(&[])).await;
    assert_eq!(served, got("", "5 by 1 for all"));
    assert_eq!(shop.counts(), (3, 0));
}

#[tokio::test(start_paused = true)]
async fn a_view_waits_for_the_first_page_to_keep() {
    let (shop, served) = waited(None).await;
    assert_eq!(served, got(HIT, "5 by 1 for all"));
    assert_eq!(shop.counts(), (2, 1));
}

#[tokio::test(start_paused = true)]
async fn a_page_like_one_kept_is_drawn_once_for_all_who_ask_first() {
    let (pages, shop) = kept().await;
    Shop::hold(&shop.draws);
    let ask = |who: &'static str| {
        let (pages, shop) = (Arc::clone(&pages), Arc::clone(&shop));
        let sent = [("host", "b"), ("cookie", who)];
        tokio::spawn(async move { get(&pages, &shop, &sent).await })
    };
    let (ann, bob) = (ask("ann"), ask("bob"));
    settle().await;
    assert_eq!(shop.counts(), (3, 0));
    shop.draws.add_permits(FREELY);
    assert_eq!(ann.await.unwrap(), got(FIRST, "5 by 1 for all"));
    // It came after the drawing began, and so has the page checked.
    assert_eq!(bob.await.unwrap(), got(HIT, "5 by 1 for all"));
    assert_eq!(shop.counts(), (3, 1));
}

#[tokio::test(start_paused = true)]
async fn a_page_taken_for_one_to_keep_in_vain_is_drawn_for_who_asked() {
    let (pages, shop) = kept().await;
    shop.say(&[]);
    let sent = |host| [("host", host), ("cookie", "ann")];
    let own = got("", "5 by 1 for ann");
    assert_eq!(get(&pages, &shop, &sent("b")).await, own);
    assert_eq!(shop.counts(), (4, 0));
    // No other is taken for one.
    assert_eq!(get(&pages, &shop, &sent("c")).await, own);
    assert_eq!(shop.counts(), (5, 0));
}

#[tokio::test(start_paused = true)]
async fn a_failure_tells_nothing_of_pages_like_it() {
    let (pages, shop) = kept().await;
    shop.respond(500);
    let sent = |host| [("host", host), ("cookie", "ann")];
    let failed = (500, String::new(), "5 by 1 for ann".to_owned());
    assert_eq!(get(&pages, &shop, &sent("b")).await, failed);
    shop.respond(200);
    let first = got(FIRST, "5 by 1 for all");
    assert_eq!(get(&pages, &shop, &sent("c")).await, first);
}

#[test]
fn pages_are_alike_that_begin_alike_and_lie_as_deep() {
    let address = |path: &str| {
        let visit = Visit::of(&format!("/games/{path}").parse().unwrap()).unwrap();
        Address::of((GAMES, &visit), &Method::GET, &headers(&[])).unwrap()
    };
    let alike = |one, other| address(one).kind() == address(other).kind();
    assert!(alike("shop/item/1", "shop/item/2?of=now"));
    assert!(alike("shop/item/1", "shop/item/1/"));
    assert!(!alike("shop/item/1", "shop/item"));
    assert!(!alike("shop/item/1", "shop/order/1"));
    assert!(!alike("shop/item/1", "till/item/1"));
    assert!(!alike("shop/", "shop/item"));
}

#[tokio::test(start_paused = true)]
async fn a_page_that_may_not_be_kept_any_more_is_forgotten() {
    let (pages, shop) = kept().await;
    shop.charge("6");
    shop.say(&[]);
    let sent = [("cookie", "ann")];
    assert_eq!(get(&pages, &shop, &sent).await, got("", "6 by 1 for ann"));
    assert_eq!(get(&pages, &shop, &sent).await, got("", "6 by 1 for ann"));
    assert_eq!(shop.counts(), (5, 1));
}

#[tokio::test(start_paused = true)]
async fn a_page_kept_stands_in_while_drawing_fails() {
    let (pages, shop) = kept().await;
    shop.charge("6");
    shop.respond(500);
    assert_eq!(get(&pages, &shop, &[]).await, got(STALE, "5 by 1 for all"));
    shop.respond(200);
    assert_eq!(
        get(&pages, &shop, &[]).await,
        got(RENEWED, "6 by 1 for all")
    );
    // With none kept, the visitor is told.
    let empty = Arc::<Pages>::default();
    shop.respond(500);
    assert_eq!(
        get(&empty, &shop, &[]).await,
        (500, String::new(), "6 by 1 for all".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_is_drawn_again_once_it_is_old() {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    shop.say(&[(CDN_CACHE_CONTROL, "max-age=60, stale-while-revalidate=30")]);
    let _own = get(&pages, &shop, &[]).await;
    settle().await;
    shop.charge("6");
    let after = |seconds| tokio::time::advance(Duration::from_secs(seconds));
    after(59).await;
    assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "5 by 1 for all"));
    after(1).await;
    assert_eq!(get(&pages, &shop, &[]).await, got(STALE, "5 by 1 for all"));
    settle().await;
    assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "6 by 1 for all"));
    shop.charge("7");
    after(90).await;
    assert_eq!(
        get(&pages, &shop, &[]).await,
        got(RENEWED, "7 by 1 for all")
    );
}

#[tokio::test(start_paused = true)]
async fn a_browser_asks_whether_what_it_has_is_the_newest() {
    let (pages, shop) = kept().await;
    let (status, headers, _) = parts(answer(&pages, &shop, &[]).await);
    assert_eq!(status, 200);
    let tag = headers["etag"].clone();
    let expected = [
        ("cache-control", "no-cache"),
        ("cache-status", HIT),
        ("content-type", "text/html"),
        ("etag", &tag),
    ];
    let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(headers, BTreeMap::from(expected));
    for unless in [&tag, "*", &format!("\"x\", W/{tag}")] {
        let sent = [("if-none-match", unless)];
        let (unchanged, bare, body) = parts(answer(&pages, &shop, &sent).await);
        assert_eq!((unchanged, body.as_str()), (StatusCode::NOT_MODIFIED, ""));
        assert_eq!(bare.get("etag"), Some(&tag));
        assert_eq!(bare.get("content-type"), None);
    }
    shop.charge("6");
    let changed = get(&pages, &shop, &[("if-none-match", &tag)]).await;
    assert_eq!(changed, got(RENEWED, "6 by 1 for all"));
    // What the app says itself stands.
    shop.charge("7");
    shop.state.lock().says.extend([
        ("etag", "\"mine\"".to_owned()),
        ("cache-control", "max-age=5".to_owned()),
    ]);
    let (_, theirs, _) = parts(answer(&pages, &shop, &[]).await);
    assert_eq!(theirs["etag"], "\"mine\"");
    assert_eq!(theirs["cache-control"], "max-age=5");
}

/// The page of a shop that shows `more` and `says` this of it, once kept, as
/// each of `asked` gets it by their `Accept-Encoding`: its headers and body.
async fn read(
    more: &str,
    says: &[(&'static str, &str)],
    asked: &[&str],
) -> Vec<(BTreeMap<String, String>, Vec<u8>)> {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    shop.state.lock().more = more.to_owned();
    let long = [(CDN_CACHE_CONTROL, "max-age=60")];
    shop.say(&[&long, says].concat());
    let _own = get(&pages, &shop, &[]).await;
    let mut read = Vec::new();
    for accepted in asked {
        let sent = [("accept-encoding", *accepted)];
        let answer = answer(&pages, &shop, &sent).await;
        let (status, headers, body) = answer.into_visited().unwrap();
        assert_eq!(status, StatusCode::OK);
        let text = |value: Vec<u8>| String::from_utf8(value).unwrap();
        let headers = headers.into_iter();
        let headers = headers.map(|(name, value)| (name.into(), text(value)));
        read.push((headers.collect(), body.to_vec()));
    }
    read
}

#[tokio::test(start_paused = true)]
async fn a_page_is_sent_packed_to_who_takes_that() {
    let more = "<li>lamp</li>".repeat(100);
    let whole = format!("5 by 1 for all{more}").into_bytes();
    let vary = [("vary", "Accept-Encoding")];
    let read = read(&more, &vary, &["gzip, br", "gzip"]).await;
    let [(packed, coded), (plain, body)] = read.as_slice() else {
        panic!("two asked");
    };
    assert_eq!(packed["content-encoding"], "br");
    assert_eq!(*coded, *Packed::of(&whole).unwrap().coded());
    assert_eq!(plain.get("content-encoding"), None);
    assert_eq!(*body, whole);
    for headers in [packed, plain] {
        assert_eq!(headers["vary"], "accept-encoding");
        assert!(headers["etag"].starts_with("W/\""), "{headers:?}");
        assert_eq!(headers["etag"], packed["etag"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_that_is_packed_is_named_by_the_tag_it_was_given() {
    let more = "<li>lamp</li>".repeat(100);
    for (given, tag) in [("\"mine\"", "W/\"mine\""), ("W/\"mine\"", "W/\"mine\"")] {
        let read = read(&more, &[("etag", given)], &["br"]).await;
        assert_eq!(read[0].0["etag"], tag);
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_is_left_as_it_is_if_it_is_short_or_the_app_says_so() {
    let begins = "5 by 1 for all".len();
    for (length, says, packed) in [
        (1024, vec![], true),
        (1023, vec![], false),
        (1024, vec![("cache-control", "no-cache")], true),
        (
            1024,
            vec![("cache-control", "max-age=5, No-Transform")],
            false,
        ),
        (1024, vec![("content-encoding", "gzip")], false),
    ] {
        let more = "a".repeat(length - begins);
        let read = read(&more, &says, &["br"]).await;
        let (headers, body) = &read[0];
        assert_eq!(headers.contains_key("vary"), packed, "{length} {says:?}");
        assert_eq!(body.len() < length, packed, "{length} {says:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_takes_the_room_of_what_is_kept_of_it() {
    let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
    shop.state.lock().more = "a".repeat(100_000);
    for _ in 0..2 {
        let _served = get(&pages, &shop, &[]).await;
    }
    assert!(pages.shelf.size() < 2000, "{}", pages.shelf.size());
}

#[tokio::test(start_paused = true)]
async fn a_page_is_kept_only_if_the_app_says_so_and_it_is_for_all() {
    let kept = |says: Vec<(&'static str, &'static str)>, status| async move {
        let (pages, shop) = (Arc::<Pages>::default(), Shop::new());
        shop.say(&says);
        shop.respond(status);
        let (_, served, _) = get(&pages, &shop, &[]).await;
        settle().await;
        let drawn = shop.counts().0;
        assert_eq!(drawn, if served == OWN { 2 } else { 1 }, "{says:?}");
        served == OWN
    };
    let long = (CDN_CACHE_CONTROL, "public, max-age=60");
    for status in [200, 301, 308, 404, 410] {
        assert!(kept(vec![long], status).await, "{status}");
    }
    for status in [201, 302, 403, 500] {
        assert!(!kept(vec![long], status).await, "{status}");
    }
    for says in [
        vec![(KEPT_WHILE, "bm8")],
        vec![(KEPT_WHILE, "bm8"), (CDN_CACHE_CONTROL, "max-age=60")],
        vec![(CDN_CACHE_CONTROL, "max-age=0, stale-while-revalidate=5")],
        vec![long, ("vary", "Accept-Encoding")],
    ] {
        assert!(kept(says.clone(), 200).await, "{says:?}");
    }
    let many = &*vec!["bm8"; 129].join(",").leak();
    for says in [
        vec![],
        vec![(KEPT_WHILE, "")],
        vec![(KEPT_WHILE, "not base64")],
        vec![(KEPT_WHILE, "bm8=not base64")],
        vec![(KEPT_WHILE, many)],
        vec![(KEPT_WHILE, "bm8"), (CDN_CACHE_CONTROL, "no-store")],
        vec![(CDN_CACHE_CONTROL, "private, max-age=60")],
        vec![(CDN_CACHE_CONTROL, "no-cache, max-age=60")],
        vec![(CDN_CACHE_CONTROL, "max-age=0")],
        vec![(CDN_CACHE_CONTROL, "max-age=soon")],
        vec![(CDN_CACHE_CONTROL, "stale-while-revalidate=5")],
        vec![long, ("set-cookie", "a=b")],
        vec![long, ("vary", "Accept-Encoding, Cookie")],
    ] {
        assert!(!kept(says.clone(), 200).await, "{says:?}");
    }
    let most = &*vec!["bm8"; 128].join(",").leak();
    assert!(kept(vec![(KEPT_WHILE, most)], 200).await);
}

/// A shelf with room for `most` pages, and what stands on it.
struct Shown {
    shelf: Shelf,
    size: usize,
}

impl Shown {
    fn new(most: usize) -> Self {
        let size = address(0).size().saturating_add(SLOT + 100);
        let shelf = Shelf::new(most.saturating_mul(size));
        Self { shelf, size }
    }

    /// The page `number` is asked for: whether it was there.
    fn ask(&self, number: usize) -> bool {
        let address = address(number);
        let there = self.shelf.find(&address).is_some();
        if !there {
            let slot = self.shelf.place(&address);
            self.shelf.weigh(&address, &slot, Some(100));
        }
        there
    }

    /// Those of `numbers` that are there, and all that are take what the
    /// shelf says.
    fn there(&self, numbers: std::ops::Range<usize>) -> Vec<usize> {
        let there = numbers.filter(|number| self.shelf.holds(&address(*number)));
        let there: Vec<usize> = there.collect();
        assert_eq!(self.shelf.size(), there.len().saturating_mul(self.size));
        there
    }
}

/// The address of a page, one of ten thousand of the same length.
fn address(number: usize) -> Arc<Address> {
    let visit = Visit::of(&format!("/games/shop/{number:04}").parse().unwrap()).unwrap();
    Arc::new(Address::of((GAMES, &visit), &Method::GET, &headers(&[])).unwrap())
}

#[test]
fn pages_asked_for_once_push_out_none_that_were_asked_for_again() {
    let shown = Shown::new(20);
    for page in 0..10 {
        assert!(!shown.ask(page));
        assert!(shown.ask(page));
    }
    for crawled in 100..1000 {
        assert!(!shown.ask(crawled));
    }
    let there: Vec<usize> = (0..10).chain(990..1000).collect();
    assert_eq!(shown.there(0..1000), there);
}

#[test]
fn a_page_asked_for_soon_after_it_left_stays() {
    let shown = Shown::new(4);
    for page in 0..5 {
        assert!(!shown.ask(page));
    }
    assert_eq!(shown.there(0..5), [1, 2, 3, 4]);
    // It left last, and comes into the main queue.
    assert!(!shown.ask(0));
    for page in 5..20 {
        assert!(!shown.ask(page));
    }
    assert_eq!(shown.there(0..20), [0, 17, 18, 19]);
    // One that left before the last is as good as new.
    assert!(!shown.ask(15));
    for page in 5..10 {
        assert!(!shown.ask(page));
    }
    assert_eq!(shown.there(0..20), [0, 7, 8, 9]);
}

#[test]
fn a_page_of_the_main_queue_stays_a_round_for_each_of_three_uses() {
    let shown = Shown::new(20);
    // Asked for twice, they are in the main queue once others come: 19 with
    // the one that comes.
    let twice = |page| {
        assert!(!shown.ask(page));
        assert!(shown.ask(page));
    };
    (0..20).for_each(twice);
    assert!(!shown.ask(100));
    assert_eq!(shown.there(0..101).first(), Some(&1));
    for (page, uses) in [(1, 5), (2, 1)] {
        for _ in 0..uses {
            assert!(shown.ask(page));
        }
    }
    let mut left = Vec::new();
    for page in 200..300 {
        twice(page);
        let gone = |used: &usize| !shown.shelf.holds(&address(*used));
        left.push([1, 2, 3].iter().filter(|used| gone(used)).count());
    }
    let rounds = [1, 2, 3].map(|gone| left.iter().position(|left| *left == gone));
    // One not used leaves in the first round, one used once in the second.
    assert_eq!(rounds, [Some(0), Some(18), Some(54)]);
}

#[test]
fn a_page_drawn_again_keeps_its_place_and_takes_what_it_takes_now() {
    let shown = Shown::new(3);
    let first = address(0);
    let slot = shown.shelf.place(&first);
    for size in [0, 500, 100] {
        shown.shelf.weigh(&first, &slot, Some(size));
        assert_eq!(shown.shelf.size(), SLOT + first.size() + size);
    }
    for page in 1..3 {
        assert!(!shown.ask(page));
    }
    shown.shelf.weigh(&first, &slot, Some(100));
    assert!(!shown.ask(3));
    assert_eq!(shown.there(0..4), [1, 2, 3]);
    // What came of a drawing of a slot that left is kept, and is not if
    // another stands there.
    shown.shelf.weigh(&first, &slot, Some(100));
    assert_eq!(shown.there(0..4), [0, 2, 3]);
    let other = Arc::new(Slot::default());
    shown.shelf.weigh(&first, &other, None);
    assert_eq!(shown.there(0..4), [0, 2, 3]);
    shown.shelf.weigh(&first, &slot, None);
    assert_eq!(shown.there(0..4), [2, 3]);
}

#[test]
fn a_page_stays_that_fills_all_the_room() {
    let address = Address::of((GAMES, &visit()), &Method::GET, &headers(&[]));
    let address = Arc::new(address.unwrap());
    let page = 100;
    let all = SLOT + address.size() + page;
    for (most, stays) in [(all, true), (all - 1, false)] {
        let shelf = Shelf::new(most);
        let slot = shelf.place(&address);
        shelf.weigh(&address, &slot, Some(page));
        assert_eq!(Arc::ptr_eq(&shelf.place(&address), &slot), stays);
    }
}
