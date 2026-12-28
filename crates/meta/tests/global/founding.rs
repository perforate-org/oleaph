//! Shards that the directory has the committees of others found.

use oleaph_bft::{Consented, Domain, Founding, Reshaping};
use oleaph_meta::tenants::founding::{self, Purpose, Stage};
use oleaph_meta::tenants::removing;

use super::super::fixture::{heirs, voted};
use super::*;

/// Asks the committee of `beside` for `shard`, for `purpose`.
pub(super) fn found(
    directory: &mut Side,
    (beside, shard): (ShardId, ShardId),
    purpose: Purpose,
) -> Settled {
    let ask = Ask::Found(beside, shard, purpose);
    directory.settle(&steward(), ask.to_bytes().unwrap(), None)
}

/// `shard` beside `EAST`, as asked in `round`, in the hands of its members.
pub(super) fn founded(shard: ShardId, round: u64) -> Founding {
    Founding::new((shard, EAST), round, heirs(&committee(&MEMBERS)))
}

/// The consent of `signers`, in the domain of `EAST`, to `reshaping`.
fn consented(reshaping: Reshaping, signers: &[u64]) -> Consented {
    let statement = reshaping.statement(vouchers(EAST).domain());
    let signatures = voted(&committee(&MEMBERS), signers, &statement);
    Consented::new(reshaping, signatures)
}

/// Tells the directory that the committee of `EAST` founded what `founding`
/// says.
fn bear(directory: &mut Side, founding: &Founding, signers: &[u64]) -> Settled {
    let consented = consented(Reshaping::Found(founding.clone()), signers);
    ask(directory, &Ask::Bear(EAST, Box::new(consented)), None)
}

/// A shard `NORTH` under the committee that `founding` hands it to, which
/// follows the directory.
pub(super) fn born(directory: &mut Side, founding: &Founding) -> Vouchers {
    done(&bear(directory, founding, &MEMBERS[1..]));
    stands(directory, founding.shard())
        .unwrap()
        .vouchers()
        .clone()
}

/// The proof of what `side` holds under `key`, on the word of `members` of
/// `committee`, who decide in `domain`.
fn proof(side: &Side, key: &[u8], (heirs, domain): (&Vouchers, Domain)) -> Certified {
    let alone = Span::new(key, End::Before([key, &[0]].concat())).unwrap();
    let kv = side.ledger.kv();
    let applied = Said::new(side.ledger.height(), side.ledger.attested());
    let keys = voting(heirs.committee(), &[11, 12, 13]);
    let certificate = attested_at(side.clock.max(Time::new(1)), applied, keys, domain);
    let shown = side
        .ledger
        .prove_keys_at(&Window::from(alone), kv.version());
    Certified::new(shown.unwrap(), certificate)
}

/// Shows the directory, which believes `heirs`, that `side` runs.
fn start(directory: &mut Side, side: &Side, heirs: &Vouchers) -> Settled {
    let shard = side.ledger.shard().id();
    let terms = directory.ledger.terms().clone();
    let believes = Setting::Peer(shard, SpaceId::DEFAULT, heirs.clone());
    let ledger = directory.ledger.clone().on(terms.with(believes));
    directory.ledger = ledger;
    let proof = proof(side, Errand::COUNT, (heirs, heirs.domain()));
    ask(directory, &Ask::Start(EAST), Some(proof))
}

/// What the directory waits for beside `EAST`.
fn wanted(directory: &Side) -> Option<(u64, ShardId, Purpose, Stage)> {
    let kv = directory.ledger.kv();
    let one = founding::of(kv, EAST).unwrap();
    let all = founding::all(kv).unwrap();
    let alone: Vec<_> = one.map(|one| (EAST, one)).into_iter().collect();
    assert_eq!(all, alone, "beside no other");
    one.map(|one| (one.round(), one.shard(), one.purpose(), one.stage()))
}

#[test]
fn a_space_moves_to_a_shard_founded_for_it_once_that_runs() {
    let (mut directory, mut east) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    let mine = Purpose::Only(SHOP);
    done(&found(&mut directory, (EAST, NORTH), mine));
    assert_eq!(wanted(&directory), Some((1, NORTH, mine, Stage::Wanted)));
    assert_eq!(stands(&directory, NORTH), None, "not yet");

    let founding = founded(NORTH, 1);
    let heirs = born(&mut directory, &founding);
    assert_eq!(wanted(&directory), Some((1, NORTH, mine, Stage::Born)));
    assert_eq!(
        (heirs.epoch(), heirs.committee()),
        (Epoch::FIRST, founding.heirs())
    );
    let east_stands = stands(&directory, EAST).unwrap();
    let north_stands = stands(&directory, NORTH).unwrap();
    assert_eq!(north_stands.peers(), east_stands.peers(), "where they are");
    assert_eq!(listed(&directory).shard(), EAST, "it stays till that runs");
    let again = bear(&mut directory, &founding, &MEMBERS);
    assert_eq!(refusal(&again), "nothing is awaited beside s3");

    let north = sharing(NORTH, EAST);
    done(&start(&mut directory, &north, &heirs));
    assert_eq!(wanted(&directory), None);
    let sharers = Tenants::sharers(directory.ledger.kv()).unwrap();
    assert_eq!(sharers, [(EAST, Taking::Any), (NORTH, Taking::Only(SHOP))]);
    let awaits = listed(&directory).awaits(SHOP).unwrap();
    assert_eq!(awaits.0, NORTH, "on its way there");
    let once = start(&mut directory, &north, &heirs);
    assert_eq!(refusal(&once), "nothing is awaited beside s3");
}

#[test]
fn a_shard_founded_for_all_is_shared_once_it_runs() {
    let (mut directory, _) = sides();
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    let sharers = |side: &Side| Tenants::sharers(side.ledger.kv()).unwrap();
    assert_eq!(sharers(&directory), [(EAST, Taking::Any)]);
    let unproved = ask(&mut directory, &Ask::Start(EAST), None);
    assert_eq!(refusal(&unproved), "no proof shows that s5 runs");
    // Another shard's proof shows nothing of it.
    let east = sharing(EAST, WEST).proof(Errand::COUNT);
    let other = ask(&mut directory, &Ask::Start(EAST), Some(east));
    assert_eq!(refusal(&other), "no proof shows that s5 runs");
    done(&start(&mut directory, &sharing(NORTH, EAST), &heirs));
    assert_eq!(
        sharers(&directory),
        [(EAST, Taking::Any), (NORTH, Taking::Any)]
    );
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# Choose an id that no shard has.
#[test]
fn only_a_steward_asks_for_a_shard_beside_one_it_placed_and_under_a_free_id() {
    let (mut directory, _) = sides();
    let mine = Ask::Found(EAST, NORTH, Purpose::Shared);
    assert!(refusal(&ask(&mut directory, &mine, None)).contains("no steward"));
    let refused = |asked: &mut Side, shards, purpose| {
        let refused = refusal(&found(asked, shards, purpose));
        assert_eq!(wanted(asked), None, "{refused}");
        refused
    };
    let nowhere = refused(&mut directory, (WEST, NORTH), Purpose::Shared);
    assert_eq!(nowhere, "nobody said where s4 stands");
    let none = refused(&mut directory, (EAST, NORTH), Purpose::Only(SHOP));
    assert_eq!(none, "t1 is not listed");
    let taken = refused(&mut directory, (EAST, EAST), Purpose::Shared);
    assert_eq!(taken, "s3 is there already, or is to be");

    // The committee of another is not to found it too.
    done(&share(&mut directory, WEST));
    done(&found(&mut directory, (WEST, NORTH), Purpose::Shared));
    let twice = found(&mut directory, (EAST, NORTH), Purpose::Shared);
    assert_eq!(refusal(&twice), "s5 is there already, or is to be");
    // But another shard, meanwhile.
    let other = ShardId::new(6);
    done(&found(&mut directory, (EAST, other), Purpose::Shared));
}

#[test]
fn a_later_ask_takes_the_place_of_one_that_nobody_answered() {
    let (mut directory, _) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    let six = ShardId::new(6);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    done(&found(&mut directory, (EAST, six), Purpose::Only(SHOP)));
    let asked = Some((2, six, Purpose::Only(SHOP), Stage::Wanted));
    assert_eq!(wanted(&directory), asked);
    // What they consented to of the first founds nothing, nor does a split,
    // the word of too few, or a committee of keys they vote with already.
    let split = oleaph_bft::Division::new(
        EAST,
        oleaph_shard::Epoch::ZERO,
        "m",
        heirs(&committee(&MEMBERS)),
    );
    let old = Founding::new((six, EAST), 2, committee(&MEMBERS));
    let others = [
        consented(Reshaping::Found(founded(NORTH, 1)), &MEMBERS),
        consented(Reshaping::Found(founded(six, 1)), &MEMBERS),
        consented(Reshaping::Found(founded(NORTH, 2)), &MEMBERS),
        consented(Reshaping::Found(founded(six, 2)), &MEMBERS[..2]),
        consented(Reshaping::Found(old), &MEMBERS),
        consented(Reshaping::Split(split), &MEMBERS),
    ];
    for consented in others {
        let refused = ask(&mut directory, &Ask::Bear(EAST, Box::new(consented)), None);
        let why = "the committee of s3 did not consent to found that";
        assert_eq!(refusal(&refused), why);
        assert_eq!(wanted(&directory), asked);
    }
    let _heirs = born(&mut directory, &founded(six, 2));
}

#[test]
fn a_steward_shares_a_shard_founded_for_a_space_that_is_gone() {
    let (mut directory, mut east) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Only(SHOP)));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    done(&ask(&mut directory, &Ask::Erase(SHOP), None));
    done(&start(&mut directory, &sharing(NORTH, EAST), &heirs));
    assert_eq!(wanted(&directory), None);
    let sharers = |side: &Side| Tenants::sharers(side.ledger.kv()).unwrap();
    assert_eq!(sharers(&directory), [(EAST, Taking::Any)]);
    done(&share(&mut directory, NORTH));
    assert_eq!(
        sharers(&directory),
        [(EAST, Taking::Any), (NORTH, Taking::Any)]
    );
}

#[test]
fn a_shard_that_a_steward_shared_before_it_was_shown_to_run_stays_shared() {
    let (mut directory, _) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Only(SHOP)));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    done(&share(&mut directory, NORTH));
    done(&start(&mut directory, &sharing(NORTH, EAST), &heirs));
    let sharers = Tenants::sharers(directory.ledger.kv()).unwrap();
    assert_eq!(sharers, [(EAST, Taking::Any), (NORTH, Taking::Any)]);
    assert_eq!(wanted(&directory), None);
    assert_eq!(listed(&directory).shard(), EAST);
}

#[test]
fn a_space_on_its_way_elsewhere_goes_to_its_shard_once_it_arrived() {
    let (mut directory, mut east) = sides();
    done(&share(&mut directory, WEST));
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Only(SHOP)));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    done(&shift(&mut directory, WEST));
    let north = sharing(NORTH, EAST);
    let early = start(&mut directory, &north, &heirs);
    assert!(refusal(&early).contains("t1 is still moving"), "{early:?}");
    run(&directory, &mut east, 1);
    let mut west = sharing(WEST, EAST);
    run(&directory, &mut west, 0);
    bring(&mut east, &mut west);
    done(&learn(&mut directory, &west));
    // Its old shard has yet to erase it.
    let still = start(&mut directory, &north, &heirs);
    assert!(refusal(&still).contains("t1 is still moving"), "{still:?}");
    run(&directory, &mut east, 2);
    done(&learn(&mut directory, &east));
    done(&start(&mut directory, &north, &heirs));
    assert_eq!(wanted(&directory), None);
    let awaits = listed(&directory).awaits(SHOP).unwrap();
    assert_eq!(awaits.0, NORTH);
}

/// Has the steward ask that `shard` is removed.
fn removes(directory: &mut Side, shard: ShardId) -> Settled {
    let ask = Ask::Remove(shard);
    directory.settle(&steward(), ask.to_bytes().unwrap(), None)
}

/// Whether the directory holds that `shard` was removed, and then nothing
/// else of it.
fn is_removed(directory: &Side, shard: ShardId) -> bool {
    let kv = directory.ledger.kv();
    let is_removed = kv.get(&removing::key(shard)).unwrap().is_some();
    if is_removed {
        assert_eq!(stands(directory, shard), None, "nowhere");
        let sharers = Tenants::sharers(kv).unwrap();
        assert!(sharers.iter().all(|(one, _)| *one != shard), "{sharers:?}");
    }
    is_removed
}

#[test]
fn each_shard_that_was_removed_has_a_key_of_its_own() {
    let key = removing::key(NORTH);
    let id = key.strip_prefix(b"tenants/removed/");
    assert_eq!(id, Some(NORTH.get().to_be_bytes().as_slice()));
}

/// The shards that anyone may have the directory remove.
fn idle(directory: &Side) -> Vec<ShardId> {
    removing::idle(directory.ledger.kv()).unwrap()
}

/// `side`, which believes the members of `shard`.
fn believing(mut side: Side, shard: ShardId) -> Side {
    let believes = Setting::Peer(shard, SpaceId::DEFAULT, vouchers(shard));
    let terms = side.ledger.terms().clone().with(believes);
    side.ledger = side.ledger.on(terms);
    side
}

/// The directory, `EAST`, and `NORTH`, founded beside that for `SHOP` alone,
/// which moved there.
fn moved() -> [Side; 3] {
    let (mut directory, mut east) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST, "the only one");
    run(&directory, &mut east, 0);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Only(SHOP)));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    let mut north = sharing(NORTH, EAST);
    done(&start(&mut directory, &north, &heirs));
    let (mut directory, mut east) = (believing(directory, NORTH), believing(east, NORTH));
    run(&directory, &mut east, 1);
    run(&directory, &mut north, 0);
    bring(&mut east, &mut north);
    done(&learn(&mut directory, &north));
    run(&directory, &mut east, 2);
    done(&learn(&mut directory, &east));
    [directory, east, north]
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# goes by itself within a minute or so after the space moved away or was
//# erased
#[test]
fn whoever_asks_has_the_shard_of_a_space_that_was_erased_removed() {
    let [mut directory, _, mut north] = moved();
    let mine = Ask::Remove(NORTH);
    let still = "s5 holds spaces, or is yet to erase some";
    assert_eq!(refusal(&removes(&mut directory, NORTH)), still);
    let not_mine = ask(&mut directory, &mine, None);
    assert!(refusal(&not_mine).contains("no steward"), "{not_mine:?}");
    assert_eq!(idle(&directory), []);

    // It stays until it proved that it erased the space.
    done(&ask(&mut directory, &Ask::Erase(SHOP), None));
    assert_eq!(refusal(&removes(&mut directory, NORTH)), still);
    run(&directory, &mut north, 1);
    done(&learn(&mut directory, &north));
    assert_eq!(idle(&directory), [NORTH]);
    assert!(!is_removed(&directory, NORTH), "not by itself");
    done(&ask(&mut directory, &mine, None));
    assert!(is_removed(&directory, NORTH), "gone");
    assert_eq!(idle(&directory), []);

    // It is none a second time, and its id is no other's.
    let why = "s5 was not founded beside another";
    assert_eq!(refusal(&removes(&mut directory, NORTH)), why);
    let used = "s5 was removed, and its id is not used again";
    let anew = found(&mut directory, (EAST, NORTH), Purpose::Shared);
    assert_eq!(refusal(&anew), used);
    let placed = stand(&mut directory, NORTH, &standing(NORTH, 0, &MEMBERS));
    assert_eq!(refusal(&placed), used);
}

#[test]
fn a_shard_that_a_space_left_is_removed_once_it_erased_what_it_kept() {
    let [mut directory, mut east, mut north] = moved();
    done(&shift(&mut directory, EAST));
    run(&directory, &mut north, 1);
    run(&directory, &mut east, 3);
    bring(&mut north, &mut east);
    done(&learn(&mut directory, &east));
    assert_eq!(listed(&directory).shard(), EAST);
    let still = "s5 holds spaces, or is yet to erase some";
    assert_eq!(refusal(&removes(&mut directory, NORTH)), still);
    assert_eq!(idle(&directory), []);
    run(&directory, &mut north, 2);
    done(&learn(&mut directory, &north));
    assert_eq!(idle(&directory), [NORTH]);
    done(&ask(&mut directory, &Ask::Remove(NORTH), None));
    assert!(is_removed(&directory, NORTH), "gone");
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# It has to hold no space by then
#[test]
fn a_steward_alone_removes_a_shard_that_all_share() {
    let (mut directory, _) = sides();
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    done(&start(&mut directory, &sharing(NORTH, EAST), &heirs));
    assert_eq!(idle(&directory), []);
    let mine = ask(&mut directory, &Ask::Remove(NORTH), None);
    assert!(refusal(&mine).contains("no steward"), "{mine:?}");
    done(&removes(&mut directory, NORTH));
    assert!(is_removed(&directory, NORTH), "gone");
    // One that nobody founded stays.
    let why = "s3 was not founded beside another";
    assert_eq!(refusal(&removes(&mut directory, EAST)), why);
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# is given up with the same command
#[test]
fn a_shard_that_never_ran_is_waited_for_no_longer_once_it_is_removed() {
    let (mut directory, _) = sides();
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    assert_eq!(idle(&directory), []);
    let mine = ask(&mut directory, &Ask::Remove(NORTH), None);
    assert!(refusal(&mine).contains("no steward"), "{mine:?}");
    done(&removes(&mut directory, NORTH));
    assert_eq!(wanted(&directory), None);
    assert!(is_removed(&directory, NORTH), "gone");
    let late = start(&mut directory, &sharing(NORTH, EAST), &heirs);
    assert_eq!(refusal(&late), "nothing is awaited beside s3");
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# is given up with the same command
#[test]
fn a_shard_that_is_only_asked_for_is_asked_for_no_longer() {
    let (mut directory, _) = sides();
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let mine = ask(&mut directory, &Ask::Remove(NORTH), None);
    assert!(refusal(&mine).contains("no steward"), "{mine:?}");
    done(&removes(&mut directory, NORTH));
    assert_eq!(wanted(&directory), None);
    assert!(!is_removed(&directory, NORTH), "there never was one");
    let late = bear(&mut directory, &founded(NORTH, 1), &MEMBERS);
    assert_eq!(refusal(&late), "nothing is awaited beside s3");
    // Its id is as good as before.
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let _heirs = born(&mut directory, &founded(NORTH, 2));
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# No shard that was started `like` it may be left.
#[test]
fn a_shard_goes_after_those_that_were_founded_beside_it() {
    let (mut directory, _) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    done(&found(&mut directory, (EAST, NORTH), Purpose::Only(SHOP)));
    let heirs = born(&mut directory, &founded(NORTH, 1));
    done(&ask(&mut directory, &Ask::Erase(SHOP), None));
    done(&start(&mut directory, &sharing(NORTH, EAST), &heirs));
    assert_eq!(idle(&directory), [NORTH]);
    let six = ShardId::new(6);
    done(&found(&mut directory, (NORTH, six), Purpose::Shared));
    let why = "s6 was founded beside s5, or is to be, and has to go first";
    assert_eq!(refusal(&removes(&mut directory, NORTH)), why);
    assert_eq!(idle(&directory), []);
    done(&removes(&mut directory, six));
    done(&removes(&mut directory, NORTH));
    assert!(is_removed(&directory, NORTH), "gone");
}

/// The ledger of `here`, which follows the directory.
fn following(here: ShardId) -> Side {
    let mut side = sharing(here, DIRECTORY);
    let follows = side.ledger.terms().clone().with(Setting::Follow(DIRECTORY));
    side.ledger = side.ledger.on(follows).listed(Arc::new(Listings::new()));
    side
}

#[test]
fn the_shard_that_founds_another_hands_it_on_as_it_follows_the_directory() {
    let (mut directory, _) = sides();
    done(&share(&mut directory, WEST));
    done(&found(&mut directory, (EAST, NORTH), Purpose::Shared));
    let domain = vouchers(DIRECTORY).domain();
    let on = (MEMBERS.as_slice(), domain);
    let (mut east, mut west) = (following(EAST), following(WEST));
    let first = follow(&mut east, &directory, on);
    assert_eq!(first, Settled::Listed(2, Vec::new()), "nothing born yet");
    let heirs = born(&mut directory, &founded(NORTH, 1));
    let beside = follow(&mut west, &directory, on);
    assert_eq!(beside, Settled::Listed(3, Vec::new()), "beside another");
    let Settled::Listed(3, parted) = follow(&mut east, &directory, on) else {
        panic!("not listed");
    };
    let [made] = parted.as_slice() else {
        panic!("one shard: {parted:?}");
    };
    assert_eq!((made.shard(), made.vouchers()), (NORTH, Some(&heirs)));
    let north = Ledger::born(made.clone()).unwrap();
    assert_eq!(north.kv().iter().count(), 0, "it holds nothing");
    let terms = north.terms();
    assert_eq!(terms.following(), Some((DIRECTORY, 3)));
    assert_eq!(terms.believes(EAST), Some(&vouchers(EAST)));

    // One that starts to follow later is told of it once.
    let mut late = following(EAST);
    let told = follow(&mut late, &directory, on);
    assert!(
        matches!(&told, Settled::Listed(3, new) if new.len() == 1),
        "{told:?}"
    );
    done(&stand(&mut directory, WEST, &standing(WEST, 0, &MEMBERS)));
    let later = follow(&mut east, &directory, on);
    assert_eq!(later, Settled::Listed(4, Vec::new()));

    // Once it is removed, nobody believes it, and nobody is told of it.
    done(&removes(&mut directory, NORTH));
    let after = follow(&mut east, &directory, on);
    assert_eq!(after, Settled::Listed(5, Vec::new()));
    assert_eq!(east.ledger.terms().believes(NORTH), None);
    let mut latest = following(EAST);
    let nothing = follow(&mut latest, &directory, on);
    assert_eq!(nothing, Settled::Listed(5, Vec::new()));
}
