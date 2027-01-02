//! What call a request asks for, what a signed one proves, and what
//! changed of one it does not.

use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey, Trust};
use oleaph_levels::Level;
use oleaph_storage::{
    Access, AppName, Call, Caller, Clock, Command, Deadline, Delivery, Digest, Edition, Encoded,
    Face, Forged, Incoming, Person, Prefix, Random, RequestHead, Shown, SignedRequest,
};

use super::{PERSON, Unasked, Unproven, asks, cookies, proven, stands, unescaped, vouched};

/// The moment the tests' requests are taken in.
const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);
/// When they expire: a minute later.
const SOON: Deadline = Deadline::from_millis(1_800_000_060_000);

const TRUST: Trust = Trust::keys_only();

fn key(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32])
}

fn signer() -> Principal {
    Principal::of(&key(1).verifying_key())
}

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

fn signed_by(seed: u8, head: RequestHead, body: &[u8]) -> SignedRequest {
    let key = key(seed);
    head.sign(body, Chain::direct(key.verifying_key()), &key)
        .unwrap()
}

/// The request of `method` to `host` and `target`, with `body`, signed.
fn signed(asked: (&str, &str, &str), body: &[u8]) -> SignedRequest {
    signed_by(1, RequestHead::new(asked, Vec::new(), SOON), body)
}

/// The call of the procedures of `named` that `request` with `body` asks for.
fn procedure(request: SignedRequest, body: &[u8], named: &str) -> Result<Call, Unasked> {
    proven(
        request,
        body,
        ("games", &app(named).into()),
        Face::Procedures,
    )
}

/// The call of the handler of `named` that `request` with `body` asks for.
fn visit(request: SignedRequest, body: &[u8], named: &str) -> Result<Call, Unasked> {
    proven(request, body, ("games", &app(named).into()), Face::Handler)
}

/// An update of the shop, as its caller signed it.
fn buying() -> Call {
    procedure(
        signed(("POST", "node:80", "/games/shop/buy?key=a&arg=7"), b"{}"),
        b"{}",
        "shop",
    )
    .unwrap()
}

/// A post to the site's handler, whose signature covers its type.
fn posting(host: &str, target: &str) -> Result<Call, Unasked> {
    let typed = vec![("content-type".into(), b"text/plain".to_vec())];
    let head = RequestHead::new(("POST", host, target), typed, SOON);
    visit(signed_by(1, head, b"hi"), b"hi", "site")
}

fn told(call: &Call, face: Face) -> Result<(), Unproven> {
    vouched(call, ("games", face), (NOW, &TRUST))
}

#[test]
fn a_signed_request_proves_the_call_it_asks_for() {
    let call = buying();
    assert_eq!(told(&call, Face::Procedures), Ok(()));
    assert_eq!(call.caller(), Caller::Principal(signer()));
    assert_eq!(call.args(), [b"7".to_vec(), b"{}".to_vec()]);
    assert_eq!(call.keys(), [b"a".to_vec()]);
    assert_eq!(call.delivery().map(Delivery::until), Some(SOON));
    let bare = procedure(
        signed(("DELETE", "node", "/games/shop/buy"), b""),
        b"",
        "shop",
    )
    .unwrap();
    assert_eq!(told(&bare, Face::Procedures), Ok(()), "no body");
}

#[test]
fn what_a_request_asks_is_the_same_whenever_and_whether_it_stands_is_not() {
    let call = buying();
    let late = Deadline::from_millis(1_800_000_060_001);
    let expired = Err(Unproven::Forged(Forged::Expiry));
    assert_eq!(stands(&call, NOW, &TRUST), Ok(()));
    assert_eq!(stands(&call, late, &TRUST), expired);
    assert_eq!(asks(&call, "games", Face::Procedures), Ok(()));
    for random in [Random::Wanted, Random::Given([7; 32])] {
        let drawing = call.clone().drawing(Some(random));
        assert_eq!(asks(&drawing, "games", Face::Procedures), Ok(()));
    }
    assert_eq!(
        asks(&call, "other", Face::Procedures),
        Err(Unproven::Another)
    );
    let post = posting("node", "/games/site/new").unwrap();
    assert_eq!(asks(&post, "games", Face::Handler), Ok(()), "a handler's");
    let request = call.proof().unwrap().clone();
    let args = vec![b"7".to_vec(), b"[]".to_vec()];
    let other = Call::app(app("shop"), b"buy".to_vec(), Vec::new(), args);
    let forged = Err(Unproven::Forged(Forged::Signature));
    let another = other.clone().proven(request);
    assert_eq!(stands(&another, NOW, &TRUST), Ok(()), "its keys may speak");
    assert_eq!(
        asks(&another, "games", Face::Procedures),
        forged,
        "another body"
    );
    let nobody = Err(Unproven::Unsigned);
    assert_eq!(stands(&other, NOW, &TRUST), nobody, "no one's");
    assert_eq!(asks(&other, "games", Face::Procedures), nobody);
}

#[test]
fn a_request_to_an_app_of_a_space_on_a_shared_shard_need_not_say_where_that_lies() {
    let area = || Prefix::new(b"\x07");
    let call = buying().within(area());
    assert_eq!(call.place(), Some(&area()));
    assert_eq!(told(&call, Face::Procedures), Ok(()));
    let elsewhere = vouched(&call, ("ledger", Face::Procedures), (NOW, &TRUST));
    assert_eq!(elsewhere, Err(Unproven::Another), "the space is told");
    let changed = call.with_shared(vec![b"another".to_vec()]);
    assert_eq!(told(&changed, Face::Procedures), Err(Unproven::Another));
    let visit = posting("node", "/games/site/new").unwrap().within(area());
    assert_eq!(told(&visit, Face::Handler), Ok(()), "a handler's");
}

#[test]
fn a_signed_read_is_not_delivered_once() {
    let call = procedure(
        signed(("GET", "node", "/games/shop/stock?arg=7"), b""),
        b"",
        "shop",
    )
    .unwrap();
    assert_eq!((call.access(), call.delivery()), (Access::Read, None));
    assert_eq!(told(&call, Face::Procedures), Ok(()));
    let visited = visit(
        signed(("QUERY", "node", "/games/site/find"), b"tea"),
        b"tea",
        "site",
    )
    .unwrap();
    assert_eq!((visited.access(), visited.delivery()), (Access::Read, None));
    assert_eq!(told(&visited, Face::Handler), Ok(()));
}

#[test]
fn each_signer_s_update_is_delivered_apart() {
    let delivery = |seed: u8| {
        let head = RequestHead::new(("POST", "node", "/games/shop/buy"), Vec::new(), SOON);
        procedure(signed_by(seed, head, b""), b"", "shop")
            .unwrap()
            .delivery()
    };
    assert_eq!(delivery(1), delivery(1), "the same request");
    assert_ne!(delivery(1), delivery(2), "another signer's");
}

#[test]
fn a_call_changed_by_the_node_is_not_the_signer_s() {
    let whole = buying();
    let request = whole.proof().unwrap().clone();
    let delivery = whole.delivery().unwrap();
    let own = Caller::Principal(signer());
    let made = |prefix: &[u8], args: &[&[u8]]| {
        let args = args.iter().map(|arg| arg.to_vec()).collect();
        Call::app(app("shop"), b"buy".to_vec(), vec![prefix.to_vec()], args).by(own.clone())
    };
    let same = made(b"a", &[b"7", b"{}"]);
    let once = same.clone().delivering(delivery);
    assert_eq!(once.clone().proven(request.clone()), whole, "the same");
    let other = Caller::Principal(Principal::of(&key(2).verifying_key()));
    let changed = [
        ("not delivered once", same),
        ("another caller", once.clone().by(other)),
        ("no caller", once.clone().by(Caller::Anonymous)),
        ("more keys", once.clone().with_shared(vec![b"b".to_vec()])),
        ("a read", once.with_access(Access::Read)),
        ("other keys", made(b"", &[b"7", b"{}"]).delivering(delivery)),
        (
            "another argument",
            made(b"a", &[b"8", b"{}"]).delivering(delivery),
        ),
        (
            "one argument more",
            made(b"a", &[b"7", b"{}", b"x"]).delivering(delivery),
        ),
    ];
    for (what, call) in changed {
        let refused = told(&call.proven(request.clone()), Face::Procedures);
        assert_eq!(refused, Err(Unproven::Another), "{what}");
    }
    let body = made(b"a", &[b"7", b"[]"]).delivering(delivery);
    assert_eq!(
        told(&body.proven(request), Face::Procedures),
        Err(Unproven::Forged(Forged::Signature)),
        "another body"
    );
    let unsigned = told(&made(b"a", &[]), Face::Procedures);
    assert_eq!(unsigned, Err(Unproven::Unsigned));
}

#[test]
fn a_request_is_to_one_app_of_one_space() {
    let call = buying();
    let elsewhere = vouched(&call, ("ledger", Face::Procedures), (NOW, &TRUST));
    assert_eq!(elsewhere, Err(Unproven::Another), "another space");
    assert_eq!(
        told(&call, Face::Handler),
        Err(Unproven::Another),
        "an app with a handler is not asked for its procedures"
    );
    let request = || signed(("POST", "node", "/games/shop/buy"), b"");
    let bank = procedure(request(), b"", "bank");
    assert_eq!(bank, Err(Unasked::Unnamed), "another app");
    let visited = visit(request(), b"", "shop").unwrap();
    assert_eq!(
        told(&visited, Face::Procedures),
        Err(Unproven::Another),
        "an app with no handler"
    );
}

#[test]
fn a_request_counts_until_it_expires_and_not_from_too_far_ahead() {
    let call = buying();
    let at = |now: u64| {
        vouched(
            &call,
            ("games", Face::Procedures),
            (Deadline::from_millis(now), &TRUST),
        )
    };
    let untimely = Err(Unproven::Forged(Forged::Expiry));
    assert_eq!(at(SOON.millis()), Ok(()));
    assert_eq!(at(SOON.millis() + 1), untimely, "expired");
    // Five minutes, and the minute a shard's clock may be behind.
    assert_eq!(at(SOON.millis() - 360_000), Ok(()));
    assert_eq!(at(SOON.millis() - 360_001), untimely, "too far ahead");
    // The node that takes it in gives no such minute.
    let request = call.proof().unwrap();
    let taken = |now: u64| request.verify(b"{}", Clock::Node(Deadline::from_millis(now)), &TRUST);
    assert_eq!(taken(SOON.millis() - 300_000), Ok(signer()));
    assert_eq!(taken(SOON.millis() - 300_001), Err(Forged::Expiry));
}

#[test]
fn a_handler_is_told_of_what_the_signature_covers() {
    let call = posting("node:80", "/games/site/notes?all").unwrap();
    assert_eq!(told(&call, Face::Handler), Ok(()));
    let (method, target, headers, body) = call.incoming().unwrap().into_parts();
    assert_eq!(method.to_string(), "POST");
    assert_eq!((&*target, body.as_slice()), ("/notes?all", &b"hi"[..]));
    let named: Vec<(&str, &[u8])> = headers
        .iter()
        .map(|(name, value)| (&**name, value.as_slice()))
        .collect();
    let expected: [(&str, &[u8]); 3] = [
        ("content-type", b"text/plain"),
        ("host", b"node:80"),
        ("x-forwarded-prefix", b"/games/site"),
    ];
    assert_eq!(named, expected);

    // A node that adds a header, or takes one away.
    let fewer: Vec<_> = headers.iter().skip(1).cloned().collect();
    let mut more = headers;
    more.push(("x-admin".into(), b"yes".to_vec()));
    for told_of in [more, fewer] {
        let incoming = Incoming::new(method, &target, told_of, body.clone());
        let changed = Call::web(app("site"), &incoming)
            .unwrap()
            .by(call.caller())
            .delivering(call.delivery().unwrap())
            .proven(call.proof().unwrap().clone());
        assert_eq!(told(&changed, Face::Handler), Err(Unproven::Another));
    }
}

//= docs/apps.md#who-gets-it
//# In a `bft` space it goes by what the signature covers: the header, which
//# `@oleaph/signer` sets from the page's cookie, or else who signed it.
#[test]
fn a_call_is_of_whom_the_covered_header_names() {
    let of = |headers: &[(&str, &[u8])]| {
        let headers = headers
            .iter()
            .map(|(name, value)| ((*name).into(), value.to_vec()))
            .collect();
        let head = RequestHead::new(("GET", "node", "/games/site/notes"), headers, SOON);
        visit(signed_by(1, head, b""), b"", "site")
            .unwrap()
            .person()
    };
    let language: (&str, &[u8]) = ("accept-language", b"ann");
    let caller = Person::named(signer().as_bytes());
    let ann = Person::named(b"ann");
    assert_eq!(of(&[language]), caller, "another header names nobody");
    assert_eq!(of(&[language, (PERSON, b"ann")]), ann);
    assert_eq!(of(&[(PERSON, b"ann"), ("x-last", b"bob")]), ann);
    assert_eq!(of(&[(PERSON, b"")]), caller, "nobody is named");
}

#[test]
fn the_headers_covered_are_signed() {
    let head = |headers| RequestHead::new(("POST", "node", "/games/site/notes"), headers, SOON);
    let typed = |value: &[u8]| head(vec![("content-type".into(), value.to_vec())]);
    let request = signed_by(1, typed(b"text/plain"), b"");
    assert_eq!(request.verify(b"", Clock::Node(NOW), &TRUST), Ok(signer()));
    for changed in [typed(b"text/html"), head(Vec::new())] {
        let (chain, signature) = request.clone().into_proof();
        let moved = SignedRequest::new(changed, chain, signature);
        assert_eq!(
            moved.verify(b"", Clock::Node(NOW), &TRUST),
            Err(Forged::Signature)
        );
    }
}

#[test]
fn an_app_s_own_origin_names_it_before_the_path_does() {
    let hosted = posting("Site.games.example:80", "/games/shop/x").unwrap();
    assert_eq!(told(&hosted, Face::Handler), Ok(()));
    let (_, target, headers, _) = hosted.incoming().unwrap().into_parts();
    assert_eq!(&*target, "/games/shop/x", "the whole path");
    assert_eq!(headers.last().unwrap().1, b"/", "mounted at the root");
    for (host, asked, why) in [
        ("shop.games.example", "/games/site/x", "another's origin"),
        ("site.other.example", "/other/site/x", "another space"),
        ("site.games", "/x", "no base"),
        ("node", "/site", "no app"),
    ] {
        assert_eq!(posting(host, asked), Err(Unasked::Unnamed), "{why}");
    }
    for host in ["1.games.example", "site.other.example", "site.games"] {
        let by_path = posting(host, "/games/site/x").unwrap();
        assert_eq!(told(&by_path, Face::Handler), Ok(()), "{host}: by its path");
    }
    for path in ["/games/bank/buy", "/other/shop/buy"] {
        let called = procedure(
            signed(("POST", "shop.games.example", path), b""),
            b"",
            "shop",
        );
        assert_eq!(called, Err(Unasked::Unnamed), "{path} names another");
    }
}

#[test]
fn a_call_carries_its_proof_as_it_encodes() {
    for call in [buying(), posting("node", "/games/site/x").unwrap()] {
        let encoded = Command::Call(call.clone()).encode().unwrap();
        let read = Encoded::decode(Level::FIRST, encoded.payload().to_vec()).unwrap();
        assert_eq!(read.command(), &Command::Call(call));
    }
}

#[test]
fn escapes_spell_bytes() {
    assert_eq!(unescaped("a%00b%fF+"), Some(b"a\0b\xff+".to_vec()));
    assert_eq!(unescaped("%+1"), None);
    assert_eq!(unescaped("%"), None);
}

#[test]
fn a_request_signed_for_a_version_tried_is_no_call_of_the_one_that_runs() {
    let edition = Edition::of(Digest::component(b"tried"));
    let beside = Shown::beside(app("site"), edition);
    let host = format!("{beside}.games.apps.example");
    let get = |to: &str| signed(("GET", to, "/notes"), b"");
    let tried = proven(get(&host), b"", ("games", &beside), Face::Handler).unwrap();
    assert_eq!(tried.edition(), Some(edition));
    assert_eq!(told(&tried, Face::Handler), Ok(()));
    let running = visit(get(&host), b"", "site");
    assert_eq!(running.unwrap_err(), Unasked::Unnamed, "of the app's own");
    let other = proven(
        get("site.games.apps.example"),
        b"",
        ("games", &beside),
        Face::Handler,
    );
    assert_eq!(other.unwrap_err(), Unasked::Unnamed, "nor the other way");
}

#[test]
fn cookies_are_told_by_their_name() {
    let sent: [&[u8]; 3] = [b"a=1; b=2;a=x=y ; aa=3", b"a=\xff", b"a; b; a="];
    assert_eq!(cookies(sent, "a").collect::<Vec<_>>(), ["1", "x=y", ""]);
    assert_eq!(cookies(sent, "c").next(), None);
}
