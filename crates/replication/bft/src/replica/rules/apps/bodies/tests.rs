use oleaph_shard::FieldedShard;
use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::ShardState;
use oleaph_storage::{
    AppName, Command, Debut, Digest, Install, Lacked, Manifest, Outcome, Packed, Prefix, Version,
};

use super::{Bodies, LOOSE_FOR};
use crate::fixture::{caller, tick, vouchers};
use crate::replica::annals::Annals;
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::listing::Parted;
use crate::replica::pieces::Piece;
use crate::replica::rules::fixture::{interpreting, prepared};
use crate::replica::terms::{Setting, Terms};
use crate::view::Time;

const NOW: Time = Time::new(5);
const PART: usize = Packed::PART;

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn part(bytes: &[u8]) -> Command {
    Command::Install(Install::Part(Packed::plain(bytes)))
}

/// That of the body `parts` make.
fn manifest(parts: &[&[u8]]) -> Manifest {
    let digests = parts.iter().map(|part| Digest::component(part)).collect();
    Manifest::new(Digest::component(&parts.concat()), digests)
}

/// The list of `parts` as the body of the shop.
fn assembly(parts: &[&[u8]]) -> Command {
    Command::Install(Install::Assembly {
        app: shop(),
        debut: Debut::Live,
        manifest: manifest(parts),
    })
}

/// Has the members make the body of `parts` ready.
fn preparation(parts: &[&[u8]]) -> Command {
    Command::Install(Install::Preparation(manifest(parts)))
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
    assert_eq!(
        bodies.read(assembly(&[b"b"]), NOW),
        Ok(whole(b"b")),
        "a part of a body held need not come again"
    );
    bodies.clear_but(None, &[Digest::component(b"b")]);
    refused(&mut bodies, assembly(&[b"a"]), "no part");
    assert_eq!(
        bodies.read(assembly(&[b"other"]), NOW),
        Ok(whole(b"other")),
        "a part not listed stays"
    );
}

#[test]
fn parts_that_make_another_body_than_said_are_not_put_together() {
    let mut bodies = holding(&[b"a", b"b"]);
    let parts = manifest(&[b"a", b"b"]).parts().to_vec();
    let manifest = Manifest::new(Digest::component(b"ba"), parts);
    let assembly = Command::Install(Install::Assembly {
        app: shop(),
        debut: Debut::Live,
        manifest: manifest.clone(),
    });
    refused(&mut bodies, assembly.clone(), "another body");
    // Told to make it ready, no member says at once that it cannot.
    let ready = Command::Install(Install::Preparation(manifest));
    assert_eq!(bodies.read(ready, NOW), Ok(Command::Tick));
    refused(&mut bodies, assembly, "another body");
}

//= docs/apps.md#install-an-app
//# Every member of the committee compiles the new version ahead of time
#[test]
fn a_body_is_made_ready_before_it_is_put_together() {
    interpreting();
    let mut bodies = holding(&[b"to be ", b"ready"]);
    refused(&mut bodies, preparation(&[b"to be ", b"lost"]), "no part");
    let ready = preparation(&[b"to be ", b"ready"]);
    let later = Time::new(NOW.get() + 1);
    assert_eq!(bodies.read(ready, later), Ok(Command::Tick), "no app's yet");
    bodies.advance(Time::new(NOW.get() + LOOSE_FOR));
    assert_eq!(bodies.loose.len(), 2, "the parts stay, as if sent again");
    bodies.making.wait();
    assert!(prepared(b"to be ready"), "apart from the ledger");
    assert_eq!(
        bodies.read(assembly(&[b"to be ", b"ready"]), NOW),
        Ok(whole(b"to be ready"))
    );
    assert_eq!(
        bodies.making.body(&manifest(&[b"to be ", b"ready"])),
        None,
        "held for no longer"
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
    let parts: Vec<Vec<u8>> = (0..127).map(|n| vec![n; PART]).collect();
    for bytes in &parts {
        assert_eq!(bodies.read(part(bytes), NOW), Ok(Command::Tick));
    }
    // The last of the room, but for what each part says of itself.
    let last = vec![127; PART - 128 * Packed::plain(b"").bytes().len()];
    assert_eq!(bodies.read(part(&last), NOW), Ok(Command::Tick));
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
    refused(&mut bodies, preparation(&over), "body");
    assert!(bodies.read(assembly(&most), NOW).is_ok());
    refused(&mut bodies, whole(&vec![0; 64 * PART + 1]), "body");
}

#[test]
fn a_space_sends_a_quarter_of_the_loose_parts_and_brings_all_it_has() {
    let mut bodies = Bodies::new();
    let areas = [b"a", b"b"].map(Prefix::new);
    let own = |part: &[u8], area: &Prefix| self::part(part).under(area).unwrap();
    let parts: Vec<Vec<u8>> = (0..33).map(|n| vec![n; PART]).collect();
    let (last, rest) = parts.split_last().unwrap();
    let mut taken = rest.iter().map(|part| own(part, &areas[0]));
    let refused_at = taken.position(|part| bodies.read(part, NOW).is_err());
    assert_eq!(
        refused_at,
        Some(31),
        "32 MiB, with what each says of itself"
    );
    let another = bodies.read(own(last, &areas[1]), NOW);
    assert!(another.is_ok(), "another has room: {another:?}");
    for part in &parts {
        let landed = bodies.land(Packed::plain(part), (&areas[0], NOW));
        assert_eq!(landed, Ok(()), "it comes along");
    }
    let held = parts.iter().map(|part| Digest::component(part));
    assert!(held.into_iter().all(|digest| bodies.part(digest).is_some()));
}

#[test]
fn only_the_bodies_of_installed_apps_stay() {
    let mut bodies = Bodies::new();
    for body in [b"one", b"two"] {
        let _whole = bodies.read(whole(body), NOW).unwrap();
    }
    bodies.clear_but(None, &[Digest::component(b"two")]);
    let kept: Vec<&Digest> = bodies.kept.keys().collect();
    assert_eq!(kept, [&Digest::component(b"two")]);
}

#[test]
fn an_engine_goes_with_the_last_app_of_it() {
    let app = |name: &str, own: &[u8]| {
        let app = name.parse().unwrap();
        let manifest = manifest(&[b"engine", own]);
        Command::Install(Install::Assembly {
            app,
            debut: Debut::Live,
            manifest,
        })
    };
    let [one, two] = [b"engine, one", b"engine, two"].map(|body| Digest::component(body));
    let mut bodies = holding(&[b"engine", b", one", b", two"]);
    assert!(bodies.read(app("one", b", one"), NOW).is_ok());
    assert!(bodies.read(app("two", b", two"), NOW).is_ok());
    assert_eq!((bodies.parts.len(), bodies.loose.len()), (3, 0));
    let engine = Digest::component(b"engine");
    bodies.clear_but(None, &[two]);
    assert_eq!(bodies.parts.len(), 2, "what was the first's alone went");
    assert!(bodies.parts.contains_key(&engine));
    // A part made ready again outlives the last app of it.
    assert!(bodies.read(preparation(&[b"engine"]), NOW).is_ok());
    bodies.clear_but(None, &[one]);
    assert_eq!(bodies.parts.keys().collect::<Vec<_>>(), [&engine]);
    bodies.advance(Time::new(NOW.get() + LOOSE_FOR));
    assert_eq!(bodies, Bodies::new());
}

#[test]
fn bodies_survive_their_encoding_and_give_the_process_what_it_runs() {
    let mut bodies = holding(&[b"loose", b"looser"]);
    let long = vec![7; 2 * PART + 3];
    let _long = bodies.read(whole(&long), NOW).unwrap();
    let _short = bodies.read(whole(b"a body to read back"), NOW).unwrap();
    let (own, chunks) = cut(&bodies);
    assert_eq!(chunks.len(), 2 + 2 + 1, "each part once");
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
        decoded(&own, &chunks[..4]),
        Err(DecodeError::Truncated),
        "a part short"
    );
}

#[test]
fn a_body_survives_its_encoding_with_every_space_whose_app_it_is() {
    let mut bodies = Bodies::new();
    let _whole = bodies.read(whole(b"of all"), NOW).unwrap();
    let digest = Digest::component(b"of all");
    let areas = [b"a", b"b"].map(Prefix::new);
    for area in [None, Some(&areas[0]), Some(&areas[1])] {
        bodies.clear_but(area, &[digest]);
    }
    let (listing, chunks) = cut(&bodies);
    let mut back = decoded(&listing, &chunks).unwrap();
    assert_eq!(back, bodies);
    for area in [None, Some(&areas[0])] {
        back.clear_but(area, &[]);
        assert!(back.kept.contains_key(&digest), "the last space has it yet");
    }
    back.clear_but(Some(&areas[1]), &[]);
    assert!(back.kept.is_empty());
}

#[test]
fn an_install_weighs_what_the_body_it_puts_together_does() {
    let bodies = holding(&[b"ab", b"cde"]);
    let weight = |command: Command| match command {
        Command::Install(install) => bodies.weigh(&install),
        other @ (Command::Tick | _) => panic!("{other:?} installs nothing"),
    };
    assert_eq!(weight(whole(b"abcd")), Ok(4));
    assert_eq!(weight(assembly(&[b"ab", b"cde", b"ab"])), Ok(7));
    assert_eq!(weight(preparation(&[b"cde"])), Ok(3));
    assert_eq!(weight(part(b"ab")), Ok(0), "it puts none together");
    assert!(weight(assembly(&[b"ab", b"lacked"])).is_err());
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
    let packed = |part: &[u8]| Packed::plain(part).bytes().to_vec();
    let mut both = fresh(&mut bodies);
    both.sort_unstable();
    assert_eq!(both, [packed(b"body"), packed(b"loose")], "the first");
    assert_eq!(fresh(&mut bodies), Vec::<Vec<u8>>::new(), "the next");
    let mut right = bodies.split_off();
    assert!(right.loose.is_empty(), "no part goes with a split");
    assert_eq!(right.kept, bodies.kept, "every body does");
    let mut joined = Bodies::new();
    joined.join(bodies.split_off());
    assert_eq!(joined.kept.keys().len(), 1, "and comes back with the shard");
    let pieces = right.cut(&mut Vec::new()).unwrap();
    assert_eq!(pieces, [Piece::fresh(packed(b"body"))], "to a new store");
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
    let [has, lacks] = [b"first half, ".as_slice(), b"a third"].map(Digest::component);
    let packed = Some(Packed::plain(b"first half, "));
    assert_eq!(
        (ledger.part(has), ledger.apps().part(lacks)),
        (packed, None)
    );
    let over = Some(Digest::component(b"second half"));
    let told = [Lacked::new(lacks, over)];
    assert_eq!(ledger.lacked(Some((None, &shop())), &[has, lacks]), told);
    let another = "another".parse().unwrap();
    let first = [Lacked::new(lacks, None)];
    assert_eq!(ledger.lacked(Some((None, &another)), &[has, lacks]), first);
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

/// `part` packed over `base`.
fn over(part: &[u8], base: &[u8]) -> Command {
    let named = Digest::component(base);
    let (manifest, cut) = Manifest::of(part);
    let lacked = [Lacked::new(Digest::component(part), Some(named))];
    let bases = [(named, Packed::new(base))].into();
    let packed = Packed::each(&manifest.pick(&cut, &lacked, &bases)).remove(0);
    assert_eq!(packed.base(), Some(named));
    Command::Install(Install::Part(packed))
}

#[test]
fn what_a_part_is_packed_over_stays_as_long_as_it() {
    let one = noise(500);
    let [two, three] = [1, 2].map(|at| [&one[at..], b"next"].concat());
    let [first, second, third] = [&one, &two, &three].map(|part| Digest::component(part));
    let mut bodies = Bodies::new();
    refused(&mut bodies, over(&two, &one), "is not held");
    let _whole = bodies.read(whole(&one), NOW).unwrap();
    assert_eq!(bodies.read(over(&two, &one), NOW), Ok(Command::Tick));
    refused(&mut bodies, over(&three, &two), "1 to");
    assert_eq!(bodies.part(second).unwrap().base(), Some(first));
    assert_eq!(bodies.part(third), None);
    // The first goes, but for what the second is over.
    bodies.clear_but(None, &[]);
    assert_eq!(bodies.parts.len(), 2, "loose, and what it is over");
    assert_eq!(bodies.read(assembly(&[&two]), NOW), Ok(whole(&two)));
    bodies.clear_but(None, &[second]);
    assert_eq!((bodies.parts.len(), bodies.kept.len()), (2, 1));
    let (own, chunks) = cut(&bodies);
    assert_eq!(decoded(&own, &chunks), Ok(bodies.clone()));
    let mut joined = Bodies::new();
    joined.join(bodies.split_off());
    assert_eq!(joined.parts.len(), 2, "both go with a split");
    bodies.clear_but(None, &[]);
    assert_eq!(bodies, Bodies::new());
    // Loose, it is read back as well.
    let mut loose = holding(&[&one]);
    assert!(loose.read(over(&two, &one), NOW).is_ok());
    let (listing, pieces) = cut(&loose);
    assert_eq!(decoded(&listing, &pieces), Ok(loose));
}

#[test]
fn a_controller_is_told_what_is_lacking_and_what_to_pack_it_over() {
    let one = noise(500);
    let [two, three] = [1, 2].map(|at| [&one[at..], b"next"].concat());
    let [first, second, third] = [&one, &two, &three].map(|part| Digest::component(part));
    let mut bodies = Bodies::new();
    let none = |part| Lacked::new(part, None);
    assert_eq!(bodies.lacked(&[first], None), [none(first)]);
    let _whole = bodies.read(whole(&one), NOW).unwrap();
    assert_eq!(bodies.lacked(&[first], None), []);
    assert_eq!(bodies.lacked(&[second], None), [none(second)], "no app's");
    let told = [Lacked::new(second, Some(first))];
    assert_eq!(bodies.lacked(&[second], Some(first)), told);
    assert!(bodies.read(over(&two, &one), NOW).is_ok());
    assert!(bodies.read(assembly(&[&two]), NOW).is_ok());
    let next = [Lacked::new(third, Some(first))];
    assert_eq!(
        bodies.lacked(&[third], Some(second)),
        next,
        "over one whole"
    );
}

#[test]
fn a_version_tried_keeps_its_body_until_the_space_keeps_it_no_more() {
    let me = Principal::of(&caller().verifying_key());
    let mut ledger =
        Ledger::new(ShardState::default()).on(Terms::first().with(Setting::Control(me)));
    let version = |body: &[u8]| Digest::component(body);
    let trying = |body: &[u8]| {
        Command::Install(Install::Assembly {
            app: shop(),
            debut: Debut::Trial,
            manifest: manifest(&[body]),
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
