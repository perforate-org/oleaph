//! What the apps of spaces that share a shard ask of daemons, as one reads and
//! answers it through a client.

use std::sync::Arc;

use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    AppName, DaemonName, Dispatch, Install, MailId, Mailed, OutcallId, Response, Version,
};

use super::apps::Caller;
use super::{Town, WEST, guest, key, name, opens, principal, ready, shares, steward};
use crate::fixture;
use crate::remote::MailPlace;
use crate::{Controller, Direct, Shards as _};

type Mails = Vec<(MailPlace, Dispatch)>;

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn bot() -> DaemonName {
    "bot".parse().unwrap()
}

/// Installs the shop in `space`, which `owner` has let the key of `seed` in as
/// `bot`.
fn installs(owner: &Caller, space: SpaceId, seed: u8) {
    fixture::know();
    let let_in = format!("bot={}", principal(&key(seed)));
    let app = shop();
    let body = b"procedures".to_vec();
    for install in [
        Install::App { app, body },
        Install::Daemons(let_in.parse().unwrap()),
    ] {
        ready(Controller::new(owner).install(space, &install)).unwrap();
    }
}

/// Has the shop of `space` ask `bot` something.
fn asks(client: &Caller, space: SpaceId) {
    let args = vec![b"bot".to_vec()];
    let call = oleaph_storage::Call::app(shop(), b"mail".to_vec(), Vec::new(), args);
    let _asked = ready(Direct::new(client).run_call(space, &call)).unwrap();
}

/// The shard that `client` knows `space` by.
fn shard(client: &Caller, space: SpaceId) -> ShardId {
    client.locate(space, b"").unwrap()
}

/// The mails to `bot` past `after` that `client` is shown of `space`.
fn mails(client: &Caller, space: SpaceId, after: Option<MailPlace>) -> Mails {
    ready(client.mails(shard(client, space), &bot(), after))
}

fn places(mails: &Mails) -> Vec<MailPlace> {
    mails.iter().map(|(place, _)| *place).collect()
}

/// A shop of ann's that asked bob something, as each is a guest of the shard.
fn asked(town: &Arc<Town>) -> ([Caller; 2], [SpaceId; 2]) {
    let [ann, bob] = [1, 2].map(|seed| guest(town, seed));
    let own = opens(&ann, "shop").unwrap();
    installs(&ann, own, 2);
    asks(&ann, own);
    let theirs = ready(bob.resolve(&name("shop"))).unwrap();
    ([ann, bob], [own, theirs])
}

//= docs/daemons.md#requests-from-a-bft-space
//# No single node of the `bft`
//# space is believed: a request counts only with its committee's proof.
#[test]
fn a_daemon_is_shown_what_the_apps_of_a_space_ask_of_it_and_answers() {
    let town = Town::new();
    let ([ann, bob], [own, theirs]) = asked(&town);
    let shown = mails(&bob, theirs, None);
    let [(MailPlace::Mail(place), dispatch)] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert_eq!(place.number(), 1);
    assert_eq!(mails(&ann, own, None), shown, "as is the owner");
    let eve = guest(&town, 3);
    let found = ready(eve.resolve(&name("shop"))).unwrap();
    assert_eq!(mails(&eve, found, None), [], "and nobody else");
    assert_eq!(mails(&bob, theirs, Some(MailPlace::Mail(*place))), []);
    let elsewhere = MailPlace::Outcall(OutcallId::new(Version::new(9), 0));
    assert_eq!(
        mails(&bob, theirs, Some(elsewhere)),
        shown,
        "from the first"
    );
    asks(&ann, own);
    let more = mails(&bob, theirs, Some(MailPlace::Mail(*place)));
    assert_eq!(more.len(), 1);

    let (posted, home, _) = dispatch.clone().into_parts();
    let response = Response::new(200, Vec::new(), b"42".to_vec());
    let mailed = Mailed::new(posted.id(), home, Ok(response));
    let hands = |client: &Caller, space| ready(Direct::new(client).hand_back(space, &mailed));
    assert!(hands(&eve, found).is_err(), "which only the daemon answers");
    assert_eq!(hands(&bob, theirs), Ok(()));
    assert_eq!(mails(&bob, theirs, None), more, "the other is still there");
}

#[test]
fn mails_of_a_space_that_moved_are_read_on_where_it_is() {
    let town = Town::new();
    shares(&town, WEST);
    let ([ann, bob], [own, theirs]) = asked(&town);
    let before = mails(&bob, theirs, None);
    let first = places(&before)[0];

    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), WEST));
    assert_eq!(moved, Ok(()));
    super::run_errands(&town);
    super::learn(&town, super::SHOP);
    asks(&ann, own);
    // The first round is told that the space is not there, and asks where it
    // is.
    assert_eq!(mails(&bob, theirs, Some(first)), []);
    let after = mails(&bob, theirs, Some(first));
    let [MailPlace::Mail(second)] = places(&after)[..] else {
        panic!("{after:?}");
    };
    let MailPlace::Mail(first) = first else {
        panic!("a mail of a space");
    };
    let numbered = |mail: MailId| (mail.line(), mail.number());
    assert_eq!(numbered(second), (first.line(), 2));
    assert_eq!(mails(&bob, theirs, None).len(), 2, "both went along");
}
