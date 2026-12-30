use futures_util::FutureExt as _;
use oleaph_consensus::{Replicated as _, Transaction as _};
use oleaph_storage::{Debut, Digest, Lacked, Manifest, Packed, Unadmitted, Unpacked};
use parking_lot::Mutex;
use proptest::prelude::*;

use super::{Consignment, SENDS, module, part_key};
use crate::alone::Alone;
use crate::apps::controllers::Installer;
use crate::apps::data::starting::tests::set_up;
use crate::apps::{Apps, Installing};
use crate::remote::client::{deliver, install};
use crate::space::{Space, SpaceName};
use crate::{MetaError, Result};

const PART: usize = Packed::PART;

pub(crate) fn digests() -> impl Strategy<Value = Vec<Digest>> {
    let bodies = proptest::collection::vec(any::<u8>(), 0..4);
    bodies.prop_map(|seeds| {
        seeds
            .iter()
            .map(|seed| Digest::component(&[*seed]))
            .collect()
    })
}

/// Parts that are lacking, some with a base.
pub(crate) fn lacked() -> impl Strategy<Value = Vec<Lacked>> {
    (digests(), proptest::option::of(any::<u8>())).prop_map(|(parts, base)| {
        let base = base.map(|seed| Digest::component(&[seed]));
        parts.iter().map(|part| Lacked::new(*part, base)).collect()
    })
}

/// Consignments, whatever their parts are.
pub(crate) fn consignments() -> impl Strategy<Value = Consignment> {
    let parts = proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..8), 0..4);
    let debuts = prop_oneof![Just(Debut::Live), Just(Debut::Trial)];
    ("[a-z]{1,8}", debuts, digests(), parts).prop_map(|(app, debut, digests, parts)| Consignment {
        app: app.parse().expect("a name"),
        debut,
        manifest: Manifest::new(Digest::component(app.as_bytes()), digests),
        parts: parts.iter().map(|part| Packed::kept(part)).collect(),
    })
}

/// That of the shop's `body` with the parts `sent`.
fn consignment(body: &[u8], sent: &[&[u8]]) -> Consignment {
    of_shop(body, Debut::Live, sent)
}

/// That of the shop's `body`, as `debut` says, with the parts `sent`.
pub(crate) fn of_shop(body: &[u8], debut: Debut, sent: &[&[u8]]) -> Consignment {
    of_app("shop", body, debut, sent)
}

/// That of the `body` of `app`.
pub(crate) fn of_app(app: &str, body: &[u8], debut: Debut, sent: &[&[u8]]) -> Consignment {
    Consignment {
        app: app.parse().unwrap(),
        debut,
        manifest: Manifest::of(body).0,
        parts: sent.iter().map(|part| Packed::new(part)).collect(),
    }
}

/// What delivering `sent` to `meta` came to.
fn delivered(meta: &Alone, sent: &Consignment) -> Installing {
    let name = SpaceName::default_name();
    let ended = deliver(meta, &name, sent, (Installer::Operator, 0)).now_or_never();
    ended.unwrap().unwrap()
}

/// The body `meta` keeps as that of `digest`.
fn kept(meta: &Alone, digest: Digest) -> Option<Vec<u8>> {
    let read = meta.read(|state| module(state.kv(), digest)).now_or_never();
    read?.ok()?.ok()??.body()
}

fn installed() -> Installing {
    Installing::Installed(Space::founding())
}

#[test]
fn a_version_is_recorded_once_all_its_parts_are_there() {
    let meta = Alone::empty();
    let [one, two] = [1, 2].map(|byte| vec![byte; PART]);
    let named = |parts: &[&[u8]]| -> Vec<Lacked> {
        let named = parts.iter().map(|part| Digest::component(part));
        named.map(|part| Lacked::new(part, None)).collect()
    };
    let first = [one.as_slice(), &two, &one].concat();
    let lacking = Installing::Lacking(named(&[&one, &two]));
    assert_eq!(delivered(&meta, &consignment(&first, &[])), lacking);
    // What was sent is no less lacking until all of it is recorded.
    assert_eq!(delivered(&meta, &consignment(&first, &[&two])), lacking);
    let digest = Digest::component(&first);
    assert_eq!(kept(&meta, digest), None, "nothing yet");
    let sent = consignment(&first, &[&two, &one, b"of no manifest"]);
    assert_eq!(delivered(&meta, &sent), installed());
    assert!(kept(&meta, digest) == Some(first), "put together");
    // The next version shares a part.
    let next = [one.as_slice(), b"end"].concat();
    // It lies where the version before had the other.
    let over = Some(Digest::component(&two));
    let end = Installing::Lacking(vec![Lacked::new(Digest::component(b"end"), over)]);
    assert_eq!(delivered(&meta, &consignment(&next, &[])), end);
    assert_eq!(
        delivered(&meta, &consignment(&next, &[b"end"])),
        installed()
    );
    assert_eq!(kept(&meta, Digest::component(&next)), Some(next));
    let stray = part_key(Digest::component(b"of no manifest"));
    let read = meta.read(|state| state.kv().get(&stray).unwrap().is_some());
    assert!(!read.now_or_never().unwrap().unwrap(), "kept by none");
}

/// Bytes that pack badly.
fn noise(length: usize) -> Vec<u8> {
    let mut state = 1_u32;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    })
    .take(length)
    .collect()
}

/// The part recorded of `digest`.
fn recorded(meta: &Alone, digest: Digest) -> Packed {
    let key = part_key(digest);
    let read = meta.read(|state| state.kv().get(&key).unwrap().map(|part| part.to_vec()));
    Packed::kept(&read.now_or_never().unwrap().unwrap().unwrap())
}

//= docs/apps.md#install-an-app
//# Where the version before has another part in the same place, the new one is
//# packed over it
#[test]
fn a_version_goes_over_the_one_before() {
    let meta = Alone::empty();
    let name = SpaceName::default_name();
    let mut body = noise(2 * PART);
    let puts = |put: &[u8]| {
        let app = "shop".parse().unwrap();
        let version = oleaph_storage::Install::App {
            app,
            body: put.to_vec(),
        };
        let ended = install(&meta, &name, &version).now_or_never().unwrap();
        assert_eq!(ended.unwrap(), installed());
        assert_eq!(kept(&meta, Digest::component(put)).as_deref(), Some(put));
        recorded(&meta, Digest::component(&put[PART..]))
    };
    let first = Digest::component(&body[PART..]);
    assert_eq!(puts(&body).base(), None);
    // The one after the next is over the same: none is over one that is
    // over another.
    for place in [PART, PART + 1] {
        body[place] ^= 1;
        let packed = puts(&body);
        assert_eq!(packed.base(), Some(first));
        assert!(packed.bytes().len() < 300, "{packed:?}");
    }
}

#[test]
fn a_part_over_one_not_recorded_is_lacking() {
    let meta = Alone::empty();
    let before = noise(1_000);
    let part = [&before[1..], b"x"].concat();
    let named = Digest::component(&before);
    let lacked = [Lacked::new(Digest::component(&part), Some(named))];
    let (manifest, cut) = Manifest::of(&part);
    let bases = [(named, Packed::new(&before))].into();
    let picked: Vec<Unpacked<'_>> = manifest.pick(&cut, &lacked, &bases);
    let sent = Consignment {
        parts: Packed::each(&picked),
        ..consignment(&part, &[])
    };
    assert_eq!(sent.parts[0].base(), Some(named));
    let lacking = Installing::Lacking(vec![Lacked::new(lacked[0].part(), None)]);
    assert_eq!(delivered(&meta, &sent), lacking);
    let whole = consignment(&before, &[&before]);
    assert_eq!(delivered(&meta, &whole), installed());
    assert_eq!(delivered(&meta, &sent), installed());
    assert_eq!(kept(&meta, Digest::component(&part)), Some(part));
}

#[test]
fn a_version_to_try_is_recorded_beside_that_of_an_app_installed() {
    let meta = Alone::empty();
    let tried = Consignment {
        debut: Debut::Trial,
        ..consignment(b"new", &[b"new"])
    };
    let unkept = Installing::Unkept(Space::founding());
    assert_eq!(delivered(&meta, &tried), unkept, "no app to try it of");
    let old = consignment(b"old", &[b"old"]);
    assert_eq!(delivered(&meta, &old), installed());
    set_up(&meta, Space::founding().id());
    assert_eq!(delivered(&meta, &tried), installed());
    let read = meta.read(|state| Apps::read(state.kv(), Ok).unwrap());
    let apps = read.now_or_never().unwrap().unwrap();
    let (_, editions) = apps.of(Space::founding().id()).next().unwrap();
    assert_eq!(editions.live(), old.manifest.body(), "it runs as before");
    assert_eq!(editions.tried(), [tried.manifest.body()]);
    let body = kept(&meta, tried.manifest.body());
    assert_eq!(body.as_deref(), Some(b"new".as_slice()));
}

#[test]
fn parts_that_make_no_body_are_not_admitted() {
    let meta = Alone::empty();
    let manifest = Manifest::new(
        Digest::component(b"another"),
        vec![Digest::component(b"a part")],
    );
    let sent = Consignment {
        manifest,
        ..consignment(b"a part", &[b"a part"])
    };
    let Installing::Unadmitted(_, Unadmitted::Unfit(says)) = delivered(&meta, &sent) else {
        panic!("another body");
    };
    assert!(says.contains("another body"), "{says}");
    let mut txn = meta.begin().now_or_never().unwrap().unwrap();
    txn.put(
        b"sizes/\0\0\0\0".to_vec(),
        b"body 5 code 1 functions 1 globals 1".to_vec(),
    );
    let _version = txn.commit().now_or_never().unwrap().unwrap();
    let large = delivered(&meta, &consignment(b"a part", &[b"a part"]));
    assert!(
        matches!(&large, Installing::Unadmitted(_, Unadmitted::Exceeds(_))),
        "{large:?}"
    );
}

/// What sending `body` comes to when each time it is answered the next of
/// `answers`, and how many parts went each time.
fn sending(body: &[u8], answers: Vec<Installing>) -> (Result<Installing>, Vec<usize>) {
    let answers = Mutex::new(answers.into_iter());
    let went = Mutex::new(Vec::new());
    let app = "shop".parse().unwrap();
    let send = |sent: Consignment| {
        assert_eq!(sent.manifest.body(), Digest::component(body));
        went.lock().push(sent.parts.len());
        std::future::ready(Ok(answers.lock().next().unwrap()))
    };
    let ended = Consignment::deliver((&app, body, Debut::Live), send, |_| {
        std::future::ready(Ok(None))
    });
    let ended = ended.now_or_never().unwrap();
    (ended, went.into_inner())
}

//= docs/apps.md#install-an-app
//# only the parts that the space does not have yet are sent
#[test]
fn a_body_is_sent_in_the_parts_said_to_be_lacking() {
    let [one, two] = [1, 2].map(|byte| vec![byte; PART]);
    let body = [one.as_slice(), &two, &one].concat();
    let lacks = |part: &[u8]| Installing::Lacking(vec![Lacked::new(Digest::component(part), None)]);
    let (ended, went) = sending(&body, vec![lacks(&one), installed()]);
    assert_eq!((ended.unwrap(), went), (installed(), vec![0, 1]));
    let (given_up, tries) = sending(&body, vec![lacks(&two); SENDS]);
    assert!(
        matches!(given_up, Err(MetaError::Contended)),
        "{given_up:?}"
    );
    assert_eq!(tries, [0, 1, 1, 1]);
}

#[test]
fn a_body_that_the_records_do_not_make_is_none() {
    let meta = Alone::empty();
    let body = b"a body with one part";
    let digest = Digest::component(body);
    let app = "shop".parse().unwrap();
    let whole = oleaph_storage::Install::App {
        app,
        body: body.to_vec(),
    };
    let name = SpaceName::default_name();
    let ended = install(&meta, &name, &whole).now_or_never().unwrap();
    assert_eq!(ended.unwrap(), installed());
    assert_eq!(kept(&meta, digest).as_deref(), Some(body.as_slice()));
    let put = |key: Vec<u8>, value: Vec<u8>| {
        let mut txn = meta.begin().now_or_never().unwrap().unwrap();
        txn.put(key, value);
        let _version = txn.commit().now_or_never().unwrap().unwrap();
        kept(&meta, digest)
    };
    let part = part_key(digest);
    assert_eq!(
        put(part.clone(), Packed::new(b"another").bytes().to_vec()),
        None
    );
    assert_eq!(
        put(part, Packed::new(body).bytes().to_vec()).as_deref(),
        Some(body.as_slice())
    );
    assert_eq!(put(super::module_key(digest), vec![1]), None, "no manifest");
}

#[test]
fn a_consignment_tells_what_it_brings() {
    let sent = of_shop(b"body", Debut::Trial, &[b"one", b"two"]);
    let parts = [b"one", b"two"].map(|part| Packed::new(part));
    assert_eq!(sent.app(), &"shop".parse().unwrap());
    assert_eq!(sent.debut(), Debut::Trial);
    assert_eq!(*sent.manifest(), Manifest::of(b"body").0);
    assert_eq!(sent.parts(), parts);
}

proptest! {
    #[test]
    fn a_consignment_survives_its_encoding(sent in consignments()) {
        let mut bytes = sent.to_bytes().unwrap();
        prop_assert_eq!(Consignment::from_bytes(&bytes), Ok(sent));
        bytes.push(0);
        prop_assert!(Consignment::from_bytes(&bytes).is_err());
    }
}
