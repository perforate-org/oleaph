use proptest::prelude::*;

use oleaph_data::{Format, Malformed, Map, Raw, TOGETHER, unmarked};

use super::Volume;
use crate::call::{Call, Query, Update};
use crate::testing::TestDb;
use crate::{Error, Migrations, Refusal};

const PAGE: u64 = 4096;

fn volume() -> Volume {
    Volume::named("v")
}

/// The volume's pages, as the database keeps them.
fn pages() -> Map<u32, Vec<u8>> {
    Map::under(volume().prefix().to_vec())
}

/// The `len` bytes from `offset` on of the volume `db` has.
fn read(db: &TestDb, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
    let mut into = vec![9; len];
    db.query(|query| volume().read(query, offset, &mut into))?;
    Ok(into)
}

#[test]
fn a_volume_grows_by_pages_of_zeros() {
    let mut db = TestDb::new();
    assert_eq!(db.query(|query| volume().size(query)), Ok(0));
    assert_eq!(db.update(|update| volume().grow(update, 0)), Ok(0));
    assert_eq!(db.update(|update| volume().grow(update, 2)), Ok(0));
    assert_eq!(db.update(|update| volume().grow(update, 255)), Ok(2));
    assert_eq!(db.query(|query| volume().size(query)), Ok(257));
    assert_eq!(read(&db, 256 * PAGE, 4096), Ok(vec![0; 4096]));
    let most = db.update(|update| volume().grow(update, u32::MAX));
    assert_eq!(most, Err(Error::OutOfBounds));
}

//= docs/app-data.md#volume
//# read and written at any byte
#[test]
fn what_is_written_is_read_across_pages() {
    let mut db = TestDb::new();
    let bytes: Vec<u8> = (1..=250).cycle().take(10_000).collect();
    let wrote = db.update(|update| {
        let _had = volume().grow(update, 4)?;
        volume().write(update, PAGE - 5, &bytes)?;
        let mut there = vec![0; 10_000];
        volume().read(update, PAGE - 5, &mut there)?;
        Ok::<_, Error>(there == bytes)
    });
    assert_eq!(wrote, Ok(true), "in the call that wrote it");
    assert_eq!(read(&db, PAGE - 5, 10_000), Ok(bytes), "and after");
    assert_eq!(read(&db, 0, 4091), Ok(vec![0; 4091]), "nothing before it");
}

//= docs/app-data.md#volume
//# A read or a write past the end fails
#[test]
fn nothing_is_read_or_written_out_of_bounds() {
    let mut db = TestDb::new();
    let _had = db.update(|update| volume().grow(update, 2)).unwrap();
    assert_eq!(read(&db, 2 * PAGE - 4, 4), Ok(vec![0; 4]), "the last bytes");
    assert_eq!(read(&db, 2 * PAGE, 0), Ok(vec![]), "none at the end");
    for (offset, len) in [(2 * PAGE - 4, 5), (2 * PAGE + 1, 0), (u64::MAX, 2)] {
        assert_eq!(read(&db, offset, len), Err(Error::OutOfBounds));
        let wrote = db.update(|update| volume().write(update, offset, &vec![1; len]));
        assert_eq!(wrote, Err(Error::OutOfBounds));
    }
}

#[test]
fn pages_dropped_from_the_front_are_gone_and_the_rest_stay() {
    let mut db = TestDb::new();
    db.update(|update| {
        let _had = volume().grow(update, 3)?;
        volume().write(update, 0, &[1; 3 * 4096])
    })
    .unwrap();
    let drop = |kept: &mut TestDb, page| kept.update(|update| volume().drop_before(update, page));
    assert_eq!(drop(&mut db, 4), Err(Error::OutOfBounds));
    assert_eq!(drop(&mut db, 2), Ok(()));
    assert_eq!(drop(&mut db, 1), Ok(()), "those before it are gone already");
    assert_eq!(read(&db, 2 * PAGE - 1, 2), Err(Error::OutOfBounds));
    assert_eq!(read(&db, 2 * PAGE, 2), Ok(vec![1; 2]));
    assert_eq!(db.query(|query| volume().size(query)), Ok(3));
    assert_eq!(db.update(|update| volume().grow(update, 1)), Ok(3));
    assert_eq!(drop(&mut db, 4), Ok(()), "every page there is");
    let kept = db.query(|query| query.range(&pages(), &(0..), 9));
    assert_eq!(kept.map(|kept| kept.len()), Ok(0));
}

//= docs/app-data.md#volume
//# A page of zeros takes no space.
#[test]
fn a_page_keeps_no_zeros_it_ends_in() {
    let mut db = TestDb::new();
    db.update(|update| {
        let _had = volume().grow(update, 2)?;
        volume().write(update, 0, &[5; 100])?;
        volume().write(update, PAGE, &[0; 4096])
    })
    .unwrap();
    let kept = |held: &TestDb| {
        held.query(|query| query.range(&pages(), &(0..), 9))
            .unwrap()
    };
    assert_eq!(kept(&db), [(0, vec![5; 100])], "nor a page of zeros");
    db.update(|update| volume().write(update, 0, &[0; 100]))
        .unwrap();
    assert_eq!(kept(&db), []);
}

#[test]
fn a_call_that_only_reads_writes_no_volume() {
    let mut db = TestDb::new();
    let _had = db.update(|update| volume().grow(update, 1)).unwrap();
    let wrote = db.query(|_| volume().write(&mut crate::handling(), 0, &[1]));
    assert_eq!(wrote, Err(Error::Refused(Refusal::ReadOnly)));
    assert_eq!(read(&db, 0, 1), Ok(vec![0]));
}

#[test]
fn volumes_of_other_keys_and_plots_are_apart() {
    let mut db = TestDb::new();
    let _had = db.update(|update| volume().of(&1).grow(update, 1)).unwrap();
    let sizes = db.query(|query| {
        [volume(), volume().of(&1), volume().in_plot(&1_u8)].map(|volume| volume.size(query))
    });
    assert_eq!(sizes, [Ok(0), Ok(1), Ok(0)]);
}

proptest! {
    /// A volume reads as the bytes written to it, whichever calls did.
    #[test]
    fn a_volume_is_its_bytes(
        steps in prop::collection::vec(
            (0..12_000_usize, prop::collection::vec(0..3_u8, 0..9_000), any::<bool>()),
            1..12,
        ),
    ) {
        let mut db = TestDb::new();
        let _had = db.update(|update| volume().grow(update, 6)).unwrap();
        let mut model = vec![0; 6 * 4096];
        for (offset, bytes, fails) in steps {
            let at = u64::try_from(offset).unwrap();
            let end = offset.saturating_add(bytes.len());
            let wrote = db.update(|update| {
                volume().write(update, at, &bytes)?;
                if fails { Err(Error::OutOfBounds) } else { Ok(()) }
            });
            if wrote.is_ok() {
                model[offset..end].copy_from_slice(&bytes);
            }
            prop_assert_eq!(read(&db, 0, model.len()).unwrap(), model.as_slice());
        }
    }
}

#[test]
fn a_layout_of_a_later_version_is_not_read_as_if_it_were_this_one() {
    let mut db = TestDb::new();
    let beside = Map::<(), Vec<u8>>::under(volume().prefix().to_vec());
    let before = db.update(|update| update.put(&beside, &(), &vec![2, 1]));
    assert_eq!(before, Ok(None));
    let unknown = Err(Error::UnknownLayout(2));
    assert_eq!(db.query(|query| volume().size(query)), unknown);
    assert_eq!(db.update(|update| volume().grow(update, 1)), unknown);
    assert_eq!(
        db.query(|query| query.get(&beside, &())),
        Ok(Some(vec![2, 1]))
    );
}

/// The same volume once each of its counts takes 8 bytes and no longer 4, and
/// then is one more.
fn wider() -> Volume {
    let widen = |update: &mut Update<'_>, volume: &Volume| {
        let pages = volume.size(update)?;
        let _had = volume.grow(update, pages)?;
        let all = u64::from(pages).saturating_mul(PAGE);
        let places: Vec<_> = (0..all).step_by(4).zip((0..).step_by(8)).collect();
        for (from, to) in places.into_iter().rev() {
            let mut count = [0; 4];
            volume.read(update, from, &mut count)?;
            let wide = u64::from(u32::from_le_bytes(count));
            volume.write(update, to, &wide.to_le_bytes())?;
        }
        Ok(())
    };
    volume().rewrite(2, widen).rewrite(4, |update, volume| {
        let mut first = [0; 8];
        volume.read(update, 0, &mut first)?;
        volume.write(
            update,
            0,
            &u64::from_le_bytes(first).saturating_add(1).to_le_bytes(),
        )
    })
}

/// A database with the volume as it was at first, for `key` and the plot 7: a
/// count in each of two pages.
fn before(key: u32) -> TestDb {
    let mut db = TestDb::new();
    db.update(|update| {
        let volume = volume().of(&key).in_plot(&7_u8);
        let _had = volume.grow(update, 3)?;
        volume.write(update, 0, &1_u32.to_le_bytes())?;
        volume.write(update, 2 * PAGE, &3_u32.to_le_bytes())
    })
    .unwrap();
    db
}

/// The first and the last count of the volume in `db` for `key`.
fn counts(query: Query<'_>, key: u32) -> Result<[u64; 2], Error> {
    let volume = wider().of(&key).in_plot(&7_u8);
    let (mut first, mut last) = ([0; 8], [0; 8]);
    volume.read(&query, 0, &mut first)?;
    volume.read(&query, 4 * PAGE, &mut last)?;
    Ok([first, last].map(u64::from_le_bytes))
}

/// The format of each key that `db` has, and what it holds.
fn kept(db: &TestDb) -> Vec<(u32, Vec<u8>)> {
    let every = Map::<Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 99)).unwrap();
    let kept = kept.iter().map(|(_, kept)| unmarked(kept).unwrap());
    kept.map(|(format, held)| (format.get(), held.to_vec()))
        .collect()
}

#[test]
fn a_volume_is_changed_as_it_is_read_and_kept_so_once_it_is_written() {
    let mut db = before(1);
    let old = kept(&db);
    assert_eq!(
        old.iter().map(|(format, _)| *format).collect::<Vec<_>>(),
        [1; 3]
    );
    db.query(|query| {
        assert_eq!(counts(*query, 1), Ok([2, 3]));
        assert_eq!(counts(*query, 1), Ok([2, 3]), "it is changed once");
    });
    assert_eq!(db.update(|update| counts(**update, 1)), Ok([2, 3]));
    assert_eq!(kept(&db), old, "who only reads writes nothing");
    db.update(|update| {
        let volume = wider().of(&1).in_plot(&7_u8);
        assert_eq!(counts(**update, 1), Ok([2, 3]));
        volume.write(update, 8, &9_u64.to_le_bytes())?;
        volume.drop_before(update, 0)
    })
    .unwrap();
    let new = kept(&db);
    assert_eq!(
        new.iter().map(|(format, _)| *format).collect::<Vec<_>>(),
        [4; 3]
    );
    assert_eq!(db.query(|query| counts(*query, 1)), Ok([2, 3]));
    let first = [&2_u64.to_le_bytes()[..], &[9]].concat();
    assert_eq!(new[1].1, first);
}

//= docs/apps.md#change-what-a-volume-holds
//# The volume is to end within its first 16 MiB.
#[test]
fn a_volume_that_is_too_large_is_left_as_it_is() {
    let mut db = TestDb::new();
    let _had = db.update(|update| volume().grow(update, TOGETHER)).unwrap();
    let once = volume().rewrite(2, |_, _| Ok(()));
    assert_eq!(db.query(|query| once.size(query)), Ok(TOGETHER));
    assert_eq!(db.update(|update| volume().grow(update, 1)), Ok(TOGETHER));
    let old = kept(&db);
    let refused = Err(Error::VolumeTooLarge);
    assert_eq!(db.query(|query| once.size(query)), refused);
    assert_eq!(db.update(|update| once.grow(update, 1)), refused);
    assert_eq!(kept(&db), old);
}

#[test]
fn only_what_changed_since_is_done_and_nothing_with_no_bytes() {
    let adds = |update: &mut Update<'_>, volume: &Volume| {
        let mut count = [0];
        volume.read(update, 0, &mut count)?;
        volume.write(update, 0, &[count[0].saturating_add(1)])
    };
    let once = volume().rewrite(2, adds);
    let mut db = TestDb::new();
    assert_eq!(db.query(|query| once.size(query)), Ok(0), "it is not there");
    let first = |of: &TestDb, volume: &Volume| {
        let mut count = [0];
        of.query(|query| volume.read(query, 0, &mut count))?;
        Ok::<_, Error>(count)
    };
    let _had = db.update(|update| volume().grow(update, 1)).unwrap();
    db.update(|update| once.write(update, 1, b"x")).unwrap();
    assert_eq!(first(&db, &once), Ok([1]));
    assert_eq!(first(&db, &once.rewrite(3, adds)), Ok([2]));
}

#[test]
fn a_page_that_is_left_over_comes_to_the_newest_format_too() {
    let mut db = TestDb::new();
    let once = || volume().rewrite(2, |_, _| Ok(()));
    let _had = db.update(|update| once().grow(update, 1)).unwrap();
    let old = b"an old one".to_vec();
    let none = db.update(|update| update.put(&pages(), &7, &old));
    assert_eq!(none, Ok(None));
    let args = vec![pages().key(&7), old.clone()];
    let call = Call::__new("oleaph:migrate".to_owned(), Vec::new(), args);
    let changes = Migrations::new().of(&once());
    let wrote = db.update(|_| changes.__call(call, |_| Ok(Vec::new())));
    assert_eq!(wrote, Ok(Vec::new()));
    assert_eq!(kept(&db).last(), Some(&(2, old)));
}

#[test]
fn a_volume_in_a_format_that_no_change_makes_is_left_as_it_is() {
    let mut db = before(1);
    let settled = volume().settled(2).of(&1).in_plot(&7_u8);
    let unknown = |number| Err(Malformed::Format(Format::new(number)).into());
    assert_eq!(db.query(|query| settled.size(query)), unknown(1));
    let fails = volume().rewrite(2, |update, volume| volume.write(update, 9 * PAGE, b"x"));
    let fails = fails.of(&1).in_plot(&7_u8);
    db.query(|query| {
        for _ in 0..2 {
            assert_eq!(fails.size(query), Err(Error::OutOfBounds));
        }
    });
    let grown = db.update(|update| wider().of(&1).in_plot(&7_u8).grow(update, 1));
    assert_eq!(grown, Ok(6));
    let first = volume().of(&1).in_plot(&7_u8);
    assert_eq!(db.query(|query| first.size(query)), unknown(4));
}

#[test]
fn the_database_has_each_volume_changed() {
    let mut db = before(5);
    assert_eq!(db.update(|update| volume().of(&6).grow(update, 1)), Ok(0));
    let every = Map::<Raw, Vec<u8>>::whole();
    let old = db.query(|query| query.range(&every, &.., 99)).unwrap();
    assert_eq!(old.len(), 4);
    let entries = old.into_iter();
    let args = entries
        .flat_map(|(key, kept)| [key.into_bytes(), kept])
        .collect();
    let none = db.update(|_| {
        let call = Call::__new("oleaph:migrate".to_owned(), Vec::new(), args);
        Migrations::new()
            .of(&wider())
            .__call(call, |_| Ok(Vec::new()))
    });
    assert_eq!(none, Ok(Vec::new()));
    assert!(kept(&db).iter().all(|(format, _)| *format == 4));
    assert_eq!(db.query(|query| counts(*query, 5)), Ok([2, 3]));
    let other = wider().of(&6);
    assert_eq!(db.query(|query| other.size(query)), Ok(2));
}

#[test]
fn a_page_that_a_volume_has_no_more_is_gone_once_it_is_written() {
    let mut db = TestDb::new();
    let bytes = vec![7; 8_192];
    db.update(|update| {
        let _had = volume().grow(update, 2)?;
        volume().write(update, 0, &bytes)
    })
    .unwrap();
    let shorter = volume().rewrite(3, |update, volume| volume.drop_before(update, 1));
    db.update(|update| shorter.write(update, PAGE, b"new"))
        .unwrap();
    let pages = kept(&db);
    assert_eq!(pages.len(), 2, "it and the page that is left");
    assert!(pages[1].1.starts_with(b"new\x07"));
}
