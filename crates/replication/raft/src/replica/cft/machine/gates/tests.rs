//! Each write once, and the binary form.

use oleaph_cft::{FastId, GivenUp};
use oleaph_codec::Reader;

use super::{Gates, WINDOW};

#[test]
fn a_write_applies_once() {
    let mut gates = Gates::default();
    let id = FastId::new(1, 5);
    assert!(!gates.holds(id));
    assert!(gates.admit(id));
    assert!(gates.holds(id));
    assert!(!gates.admit(id), "taken back, it applies no more");
    assert!(!gates.holds(FastId::new(2, 5)), "another gateway's");
    assert!(gates.admit(FastId::new(1, 3)), "an earlier one, late");
}

#[test]
fn writes_far_below_the_top_count_as_held() {
    let mut gates = Gates::default();
    assert!(gates.admit(FastId::new(1, WINDOW + 10)));
    assert!(gates.holds(FastId::new(1, 10)), "the window's edge");
    assert!(!gates.holds(FastId::new(1, 11)), "inside the window");
    assert!(gates.admit(FastId::new(1, 11)));
    assert!(gates.admit(FastId::new(1, 2 * WINDOW + 11)));
    assert!(gates.holds(FastId::new(1, 11)), "now below the window");
    let mut out = Vec::new();
    gates.put(&mut out);
    // The gateway, the top, one number kept: the one just applied, and
    // none withheld.
    assert_eq!(out.len(), 4 + 8 + 8 + 4 + 8 + 4);
}

#[test]
fn gates_round_trip() {
    let mut gates = Gates::default();
    for (gate, seq) in [(1, 4), (1, 9), (7, 2)] {
        assert!(gates.admit(FastId::new(gate, seq)));
    }
    gates.drop_write(FastId::new(7, 3));
    let mut out = Vec::new();
    gates.put(&mut out);
    let mut reader = Reader::new(&out);
    assert_eq!(Gates::read(&mut reader).unwrap(), gates);
    assert!(reader.finish().is_ok());
}

#[test]
fn a_write_given_up_on_is_held_from_then_on() {
    let mut gates = Gates::default();
    gates.give_up(1, GivenUp::default());
    assert_eq!(gates, Gates::default(), "none given up, nothing noted");
    assert!(gates.admit(FastId::new(1, WINDOW + 10)));
    gates.give_up(1, [9, WINDOW + 3].into_iter().collect::<GivenUp>());
    assert!(gates.holds(FastId::new(1, WINDOW + 3)), "given up on");
    assert!(gates.withholds(FastId::new(1, WINDOW + 3)), "withheld");
    assert!(!gates.withholds(FastId::new(1, WINDOW + 10)), "applied");
    assert!(
        !gates.admit(FastId::new(1, WINDOW + 3)),
        "so it never applies"
    );
    assert!(
        !gates.holds(FastId::new(2, WINDOW + 3)),
        "another gateway's"
    );
    assert!(gates.holds(FastId::new(1, 9)), "below the window anyway");
    let mut out = Vec::new();
    gates.put(&mut out);
    // The gateway, the top, two numbers: the one applied and the one
    // given up on, inside the window.
    assert_eq!(out.len(), 4 + 8 + 8 + 4 + 8 + 4 + 8);
    gates.give_up(1, std::iter::once(WINDOW + 10).collect::<GivenUp>());
    assert!(
        !gates.withholds(FastId::new(1, WINDOW + 10)),
        "applied before"
    );
}

#[test]
fn a_write_dropped_is_withheld_until_below_the_window() {
    let mut gates = Gates::default();
    let id = FastId::new(1, 5);
    gates.drop_write(id);
    assert!(gates.withholds(id), "dropped");
    assert!(!gates.admit(id), "so it never applies");
    assert!(gates.admit(FastId::new(1, WINDOW + 4)));
    assert!(gates.withholds(id), "within the window");
    assert!(gates.admit(FastId::new(1, WINDOW + 6)));
    assert!(!gates.withholds(id), "below it, held as any");
    assert!(gates.holds(id));
}
