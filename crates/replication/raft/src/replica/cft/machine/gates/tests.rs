//! Each write once, and the binary form.

use oleaph_cft::FastId;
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
    // The gateway, the top, one number kept: the one just applied.
    assert_eq!(out.len(), 4 + 8 + 8 + 4 + 8);
}

#[test]
fn gates_round_trip() {
    let mut gates = Gates::default();
    for (gate, seq) in [(1, 4), (1, 9), (7, 2)] {
        assert!(gates.admit(FastId::new(gate, seq)));
    }
    let mut out = Vec::new();
    gates.put(&mut out);
    let mut reader = Reader::new(&out);
    assert_eq!(Gates::read(&mut reader).unwrap(), gates);
    assert!(reader.finish().is_ok());
}
