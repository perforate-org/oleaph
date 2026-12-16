use std::cell::Cell;

use oleaph_storage::{Call, Digest};

use super::{draw, fraction, seed, step};

#[test]
fn draws_step_on_as_xorshift64_star() {
    let state = Cell::new(1);
    let drawn: Vec<u64> = (0..3).map(|_| step(&state)).collect();
    assert_eq!(
        drawn,
        [
            0x47e4_ce4b_896c_dd1d,
            0xabcf_a6a8_e079_651d,
            0xb9d1_0d8f_eb73_1f57
        ]
    );
}

#[test]
fn a_fraction_is_of_the_top_bits_in_zero_to_one() {
    assert_eq!(fraction(0).to_bits(), 0.0_f64.to_bits());
    assert_eq!(fraction(1 << 63).to_bits(), 0.5_f64.to_bits());
    assert_eq!(
        fraction(0xFFF).to_bits(),
        0.0_f64.to_bits(),
        "low bits drop"
    );
    let top = fraction(u64::MAX);
    assert!(top < 1.0 && top > 0.999_999, "{top}");
}

#[test]
fn draws_fall_within_their_bounds_and_reach_each() {
    let state = Cell::new(7);
    let mut seen = [false; 3];
    for _ in 0..200 {
        let Ok(mlua::Value::Integer(drawn)) = draw(&state, &[5, 7]) else {
            panic!("an integer");
        };
        let at = usize::try_from(drawn - 5).unwrap();
        seen[at] = true;
    }
    assert_eq!(seen, [true; 3]);
    let Ok(mlua::Value::Number(drawn)) = draw(&state, &[]) else {
        panic!("a number");
    };
    assert!((0.0..1.0).contains(&drawn));
    assert!(draw(&state, &[3, 2]).is_err(), "empty");
    assert!(draw(&state, &[1, 2, 3]).is_err(), "too many");
}

#[test]
fn a_seed_is_of_the_call_and_its_moment_and_odd() {
    let call = |last: &[u8]| Call::new(Digest::of(b"x"), vec![b"k".to_vec()], vec![last.to_vec()]);
    let digest = Digest::of(b"x");
    assert_eq!(seed(digest, &call(b"a"), 5), 0x8dc5_3a67_a01e_129b);
    assert_eq!(
        seed(digest, &call(b"b"), 5),
        0x8dc1_3a67_a01a_29c5,
        "made odd"
    );
}
