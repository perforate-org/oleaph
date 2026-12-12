use oleaph_client::Place;

use super::{Flow, Found, Seen, Toward, ahead, bounds, place, unread};
use crate::command::Seek;
use crate::reply::Reply;

#[test]
fn indexes_name_places_from_either_end() {
    assert_eq!(place(0), Place::Ahead(0));
    assert_eq!(place(3), Place::Ahead(3));
    assert_eq!(place(-1), Place::Behind(0));
    assert_eq!(place(-3), Place::Behind(2));
    assert_eq!(place(i64::MIN), Place::Behind(i64::MAX.unsigned_abs()));
}

#[test]
fn bounds_count_as_redis_counts() {
    assert_eq!(bounds(0, -1, 5), Some((0, 4)));
    assert_eq!(bounds(1, 2, 5), Some((1, 2)));
    assert_eq!(bounds(-2, -1, 5), Some((3, 4)));
    assert_eq!(bounds(0, 9, 5), Some((0, 4)));
    assert_eq!(bounds(-9, 0, 5), Some((0, 0)));
    assert_eq!(bounds(2, 2, 5), Some((2, 2)));
    assert_eq!(bounds(3, 1, 5), None);
    assert_eq!(bounds(0, -9, 5), None);
    assert_eq!(bounds(0, 0, 0), None);
    assert_eq!(bounds(5, 9, 5), None);
}

#[test]
fn reads_go_on_a_window_at_a_time() {
    assert_eq!(unread(0, 3, 4), Some(3));
    assert_eq!(unread(0, 4, 4), Some(4));
    assert_eq!(unread(0, 5, 4), None);
    assert_eq!(unread(2, 0, 2), Some(2));
    let most = oleaph_client::MOST_RANKED;
    assert_eq!(
        ahead(0, Toward::Back),
        (Place::Ahead(0), Place::Ahead(most - 1))
    );
    assert_eq!(
        ahead(5, Toward::Front),
        (Place::Behind(most + 4), Place::Behind(5))
    );
}

fn values(texts: &[&str]) -> Vec<Vec<u8>> {
    texts.iter().map(|text| text.as_bytes().to_vec()).collect()
}

/// What `LPOS v` with `seek` answers of a list read in windows of
/// `held`, each as the search reads it.
fn sought(seek: Seek, windows: &[&[&str]]) -> Reply {
    let length = windows.iter().map(|window| window.len()).sum::<usize>();
    let length = u64::try_from(length).unwrap();
    let mut found = Found::new(b"v", seek);
    let mut looked = 0;
    for window in windows {
        if found.look_through(&values(window), Seen { looked, length }) == Flow::Done {
            break;
        }
        looked = looked
            .checked_add(u64::try_from(window.len()).unwrap())
            .unwrap();
    }
    found.reply()
}

#[test]
fn a_search_answers_its_rank_count_and_length() {
    // The list is v x v v.
    let front: &[&[&str]] = &[&["v", "x"], &["v", "v"]];
    let seek = |rank, count, most| Seek { rank, count, most };
    assert_eq!(sought(seek(1, None, 0), front), Reply::Integer(0));
    assert_eq!(sought(seek(2, None, 0), front), Reply::Integer(2));
    assert_eq!(sought(seek(4, None, 0), front), Reply::Nil);
    assert_eq!(
        sought(seek(1, Some(0), 0), front),
        Reply::Array(vec![
            Reply::Integer(0),
            Reply::Integer(2),
            Reply::Integer(3)
        ])
    );
    assert_eq!(
        sought(seek(2, Some(1), 0), front),
        Reply::Array(vec![Reply::Integer(2)])
    );
    assert_eq!(
        sought(seek(1, Some(0), 3), front),
        Reply::Array(vec![Reply::Integer(0), Reply::Integer(2)])
    );
    assert_eq!(sought(seek(2, None, 2), front), Reply::Nil);
    // From the back, the windows come last first, each in list order.
    let back: &[&[&str]] = &[&["v", "v"], &["v", "x"]];
    assert_eq!(sought(seek(-1, None, 0), back), Reply::Integer(3));
    assert_eq!(sought(seek(-3, None, 0), back), Reply::Integer(0));
    assert_eq!(
        sought(seek(-1, Some(0), 0), back),
        Reply::Array(vec![
            Reply::Integer(3),
            Reply::Integer(2),
            Reply::Integer(0)
        ])
    );
    assert_eq!(
        sought(seek(-1, Some(0), 3), back),
        Reply::Array(vec![Reply::Integer(3), Reply::Integer(2)])
    );
}
