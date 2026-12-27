use oleaph_shard::FieldedShard;
use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::ShardState;
use oleaph_storage::{AppName, Command, Debut, Digest, Install, Outcome, Version};

use super::{Bodies, LOOSE_FOR, PART};
use crate::fixture::{caller, tick, vouchers};
use crate::replica::annals::Annals;
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::listing::Parted;
use crate::replica::pieces::Piece;
use crate::replica::rules::fixture::{interpreting, prepared};
use crate::replica::terms::{Setting, Terms};
use crate::view::Time;

const NOW: Time = Time::new(5);

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn part(bytes: &[u8]) -> Command {
    Command::Install(Install::Part(bytes.to_vec()))
}

/// The list of `parts` as the body of the shop.
fn assembly(parts: &[&[u8]]) -> Command {
    Command::Install(Install::Assembly {
        app: shop(),
        debut: Debut::Live,
        parts: parts.iter().map(|part| Digest::component(part)).collect(),
    })
}

/// Has the members make the body of `parts` ready.
fn preparation(parts: &[&[u8]]) -> Command {
    let parts = parts.iter().map(|part| Digest::component(part)).collect();
    Command::Install(Install::Preparation(parts))
}

fn whole(body: &[u8]) -> Command {
    Command::Install(Install::App {
        app: shop(),
        body: body.to_vec(),
    })
}

/// A bodies that took in `parts`.
fn holding(parts: &[&[u8]]) -> Bodies {
    let mut bodies = Bodies::new();
    for bytes in parts {
        assert_eq!(bodies.read(part(bytes), NOW), Ok(Command::Tick));
    }
    bodies
}

/// That `bodies` refuses `command` for a reason that says `word`, and
/// stays as it was.
fn refused(bodies: &mut Bodies, command: Command, word: &str) {
    let before = bodies.clone();
    let refusal = bodies.read(command, NOW).unwrap_err().to_string();
    assert!(refusal.contains(word), "{refusal}");
    assert_eq!(*bodies, before, "{refusal}");
}

/// The bodies's own bytes and its chunks, all fresh.
fn cut(bodies: &Bodies) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut own = Vec::new();
    let pieces = bodies.clone().cut(&mut own).unwrap();
    let chunks = pieces.into_iter().filter_map(Piece::into_fresh).collect();
    (own, chunks)
}

fn decoded(own: &[u8], chunks: &[Vec<u8>]) -> Result<Bodies, DecodeError> {
    let mut reader = Reader::new(own);
    let bodies = Bodies::decode(&mut reader, &mut chunks.iter().map(Vec::as_slice))?;
    reader.finish()?;
    Ok(bodies)
}

#[test]
fn a_body_is_put_together_from_its_parts_in_the_order_listed() {
    let mut bodies = holding(&[b"b", b"a", b"other"]);
    refused(
        &mut bodies,
        assembly(&[b"a", b"c"]),
        &Digest::component(b"c").hex(),
    );
    assert_eq!(
        bodies.read(assembly(&[b"a", b"b", b"a"]), NOW),
        Ok(whole(b"aba")),
        "one part twice"
    );
    refused(&mut bodies, assembly(&[b"a"]), "no part");
    assert_eq!(
        bodies.read(assembly(&[b"other"]), NOW),
        Ok(whole(b"other")),
        "a part not listed stays"
    );
}

#[test]
fn a_body_is_made_ready_before_it_is_put_together() {
    interpreting();
    let mut bodies = holding(&[b"to be ", b"ready"]);
    let before = bodies.clone();
    refused(&mut bodies, preparation(&[b"to be ", b"lost"]), "no part");
    let ready = preparation(&[b"to be ", b"ready"]);
    assert_eq!(bodies.read(ready, NOW), Ok(Command::Tick), "no app's yet");
    assert_eq!(bodies, before, "the parts stay");
    assert!(prepared(b"to be ready"), "begun on");
    assert_eq!(
        bodies.read(assembly(&[b"to be ", b"ready"]), NOW),
        Ok(whole(b"to be ready"))
    );
}

#[test]
fn a_command_that_installs_no_body_is_as_it_was() {
    let mut bodies = Bodies::new();
    let removal = Command::Install(Install::Removal(shop()));
    for command in [Command::Tick, removal, whole(b"body")] {
        assert_eq!(bodies.read(command.clone(), NOW), Ok(command));
    }
}

#[test]
fn a_part_is_dropped_an_hour_after_it_last_came() {
    let mut bodies = holding(&[b"a", b"b"]);
    let later = Time::new(NOW.get() + 1);
    let _again = bodies.read(part(b"a"), later);
    bodies.advance(Time::new(NOW.get() + LOOSE_FOR - 1));
    assert_eq!(bodies.loose.len(), 2, "not yet");
    bodies.advance(Time::new(NOW.get() + LOOSE_FOR));
    assert!(
        bodies.loose.contains_key(&Digest::component(b"a")),
        "sent again"
    );
    assert_eq!(bodies.loose.len(), 1, "the other dropped");
    bodies.advance(Time::new(later.get() + LOOSE_FOR));
    assert_eq!(bodies, Bodies::new());
}

#[test]
fn parts_and_bodies_are_bounded() {
    let mut bodies = Bodies::new();
    refused(&mut bodies, part(b""), "1 to");
    refused(&mut bodies, part(&vec![0; PART + 1]), "1 to");
    let parts: Vec<Vec<u8>> = (0..128).map(|n| vec![n; PART]).collect();
    for bytes in &parts {
        assert_eq!(bodies.read(part(bytes), NOW), Ok(Command::Tick));
    }
    refused(&mut bodies, part(b"one more"), "at most");
    assert_eq!(
        bodies.read(part(&parts[0]), NOW),
        Ok(Command::Tick),
        "one it has takes no more"
    );
    // 64 MiB of body, and no more.
    let most: Vec<&[u8]> = vec![&parts[0]; 64];
    let over: Vec<&[u8]> = vec![&parts[0]; 65];
    refused(&mut bodies, assembly(&over), "body");
    assert!(bodies.read(assembly(&most), NOW).is_ok());
    refused(&mut bodies, whole(&vec![0; 64 * PART + 1]), "body");
}

#[test]
fn only_the_bodies_of_installed_apps_stay() {
    let mut bodies = Bodies::new();
    for body in [b"one", b"two"] {
        let _whole = bodies.read(whole(body), NOW).unwrap();
    }
    bodies.clear_but(&[Digest::component(b"two")]);
    let kept: Vec<&Digest> = bodies.kept.keys().collect();
    assert_eq!(kept, [&Digest::component(b"two")]);
}

#[test]
fn bodies_survive_their_encoding_and_give_the_process_what_it_runs() {
    let mut bodies = holding(&[b"loose", b"looser"]);
    let long = vec![7; 2 * PART + 3];
    let _long = bodies.read(whole(&long), NOW).unwrap();
    let _short = bodies.read(whole(b"a body to read back"), NOW).unwrap();
    let (own, chunks) = cut(&bodies);
    assert_eq!(chunks.len(), 2 + 3 + 1, "the parts, then the pieces");
    assert_eq!(
        oleaph_storage::module(Digest::component(&long)),
        None,
        "not yet"
    );
    assert_eq!(decoded(&own, &chunks), Ok(bodies));
    assert_eq!(
        oleaph_storage::module(Digest::component(&long)).as_deref(),
        Some(long.as_slice())
    );
    assert_eq!(
        decoded(&own, &chunks[..5]),
        Err(DecodeError::Truncated),
        "a piece short"
    );
    assert_eq!(
        decoded(&own, &chunks[..1]),
        Err(DecodeError::Truncated),
        "a part short"
    );
}

#[test]
fn bodies_read_only_in_the_order_of_their_digests() {
    let (own, mut chunks) = cut(&holding(&[b"a", b"b"]));
    chunks.reverse();
    assert_eq!(decoded(&own, &chunks), Err(DecodeError::Invalid), "parts");
    let twice = vec![chunks[0].clone(); 2];
    assert_eq!(
        decoded(&own, &twice),
        Err(DecodeError::Invalid),
        "one twice"
    );
    let mut bodies = Bodies::new();
    for body in [b"a", b"b"] {
        let _whole = bodies.read(whole(body), NOW).unwrap();
    }
    let (listing, mut pieces) = cut(&bodies);
    pieces.reverse();
    assert_eq!(
        decoded(&listing, &pieces),
        Err(DecodeError::Invalid),
        "bodies"
    );
}

#[test]
fn a_checkpoint_hands_each_piece_over_once() {
    let mut bodies = holding(&[b"loose"]);
    let _whole = bodies.read(whole(b"body"), NOW).unwrap();
    let fresh = |from: &mut Bodies| -> Vec<Vec<u8>> {
        let pieces = from.cut(&mut Vec::new()).unwrap();
        assert_eq!(pieces.len(), 2, "each named");
        pieces.into_iter().filter_map(Piece::into_fresh).collect()
    };
    let both = [b"loose".to_vec(), b"body".to_vec()];
    assert_eq!(fresh(&mut bodies), both, "the first checkpoint");
    assert_eq!(fresh(&mut bodies), Vec::<Vec<u8>>::new(), "the next");
    let mut right = bodies.split_off();
    assert!(right.loose.is_empty(), "no part goes with a split");
    assert_eq!(right.kept, bodies.kept, "every body does");
    let mut joined = Bodies::new();
    joined.join(bodies.split_off());
    assert_eq!(joined.kept.keys().len(), 1, "and comes back with the shard");
    let pieces = right.cut(&mut Vec::new()).unwrap();
    assert_eq!(pieces, [Piece::fresh(b"body".to_vec())], "to a new store");
}

#[test]
fn a_controller_installs_an_app_in_parts_and_a_state_taken_brings_its_body() {
    let me = Principal::of(&caller().verifying_key());
    let on = || Ledger::new(ShardState::default()).on(Terms::first().with(Setting::Control(me)));
    let mut ledger = on();
    let body = [b"first half, ".as_slice(), b"second half"].concat();
    let version = Digest::component(&body);
    let early = assembly(&[b"first half, ", b"second half"]);
    let sent = vec![
        early.clone(),
        part(b"first half, "),
        part(b"second half"),
        early,
    ];
    let settled = ledger.apply(&tick(1, sent), &vouchers());
    assert!(
        matches!(
            settled.as_slice(),
            [Settled::Disallowed(_), Settled::Applied(_), Settled::Applied(_), Settled::Applied(done)]
                if *done == oleaph_shard::Applied::Data(Outcome::Committed(Version::new(3)))
        ),
        "{settled:?}"
    );
    let installed: Vec<_> = ledger
        .kv()
        .apps()
        .map(|(app, editions)| (app.clone(), editions.live()))
        .collect();
    assert_eq!(installed, [(shop(), version)]);
    let encoded = ledger.encoded();
    let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    let mut fresh = on();
    let _taken = fresh.leap(snapshot.milestone(), &encoded).unwrap();
    assert_eq!(fresh, ledger, "with the body");
    let removal = Command::Install(Install::Removal(shop()));
    let _removed = fresh.apply(&tick(9, vec![removal]), &vouchers());
    let bodies: BTreeSet<_> = fresh.apps().bodies.kept.keys().collect();
    assert!(bodies.is_empty(), "gone with the app");
    let parted =
        Parted::new(FieldedShard::default(), Terms::first()).with(ledger.apps().split_off());
    let mut bytes = Vec::new();
    parted.encode(&mut bytes).unwrap();
    assert_eq!(Parted::decode(&bytes), Ok(parted.clone()));
    assert_eq!(
        Ledger::born(parted).unwrap().apps().bodies.kept,
        ledger.apps().bodies.kept,
        "a split hands the body on"
    );
}

#[test]
fn a_version_tried_keeps_its_body_until_the_namespace_keeps_it_no_more() {
    let me = Principal::of(&caller().verifying_key());
    let mut ledger =
        Ledger::new(ShardState::default()).on(Terms::first().with(Setting::Control(me)));
    let version = |body: &[u8]| Digest::component(body);
    let trying = |body: &[u8]| {
        let parts = vec![version(body)];
        Command::Install(Install::Assembly {
            app: shop(),
            debut: Debut::Trial,
            parts,
        })
    };
    let early = ledger.apply(&tick(1, vec![part(b"0"), trying(b"0")]), &vouchers());
    assert!(
        matches!(
            early.as_slice(),
            [
                Settled::Applied(_),
                Settled::Applied(oleaph_shard::Applied::Data(Outcome::Aborted(_)))
            ]
        ),
        "no app to try it of: {early:?}"
    );
    let _live = ledger.apply(&tick(2, vec![whole(b"live")]), &vouchers());
    let bodies = |of: &Ledger| {
        of.apps()
            .bodies
            .kept
            .keys()
            .copied()
            .collect::<BTreeSet<_>>()
    };
    for (at, body) in (3..).zip([b"1", b"2", b"3", b"4"]) {
        let _tried = ledger.apply(&tick(at, vec![part(body), trying(body)]), &vouchers());
    }
    let last = [
        version(b"live"),
        version(b"2"),
        version(b"3"),
        version(b"4"),
    ];
    assert_eq!(bodies(&ledger), BTreeSet::from(last), "the last three");
    let switch = Command::Install(Install::Switch {
        app: shop(),
        digest: version(b"3"),
    });
    let _switched = ledger.apply(&tick(8, vec![switch]), &vouchers());
    assert_eq!(bodies(&ledger), BTreeSet::from(last), "none is dropped");
    let live = ledger.kv().apps().map(|(_, editions)| editions.live());
    assert_eq!(live.collect::<Vec<_>>(), [version(b"3")]);
}
