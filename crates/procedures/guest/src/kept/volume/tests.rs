use proptest::prelude::*;

use oleaph_data::Map;

use super::Volume;
use crate::testing::TestDb;
use crate::{Error, Refusal};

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
