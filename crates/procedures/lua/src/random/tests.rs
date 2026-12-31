use std::cell::Cell;

use oleaph_storage::{Call, Digest};

use super::{draw, fraction, seed, started, step};

/// A draw within `bounds`, as Lua writes it.
fn told(state: &Cell<u64>, bounds: &[f64]) -> String {
    draw(state, bounds).unwrap().to_string()
}

#[test]
fn draws_from_a_seed_are_those_of_redis() {
    // What Redis 7.0.15 replies to
    // `math.randomseed(42) return {math.random(1000000), math.random(5, 7),
    // tostring(math.random())}`.
    let state = Cell::new(started(42));
    assert_eq!(told(&state, &[1_000_000.0]), "744526");
    assert_eq!(told(&state, &[5.0, 7.0]), "6");
    let last = draw(&state, &[]).unwrap();
    assert!((last - 0.111_085_282_224_74).abs() < 1e-14, "{last}");
    // And to one draw up to a million from each of these.
    for (seed, drawn) in [
        (7, "266445"),
        (-1, "300026"),
        (0, "170829"),
        (4_294_967_297, "41631"),
        (2_147_483_648, "670829"),
    ] {
        let from = Cell::new(started(seed));
        assert_eq!(told(&from, &[1_000_000.0]), drawn, "{seed}");
    }
}

#[test]
fn a_fraction_is_from_zero_to_less_than_one() {
    assert_eq!(fraction(0).to_string(), "0");
    assert_eq!(fraction((1 << 31) - 1).to_string(), "0", "around");
    let top = fraction((1 << 31) - 2);
    assert!(top < 1.0 && top > 0.999_999, "{top}");
}

#[test]
fn draws_fall_within_their_bounds_and_reach_each() {
    let state = Cell::new(7);
    let mut seen = Vec::new();
    for _ in 0..200 {
        let drawn = draw(&state, &[5.0, 7.9]).unwrap();
        if !seen.contains(&drawn) {
            seen.push(drawn);
        }
    }
    seen.sort_by(f64::total_cmp);
    assert_eq!(seen, [5.0, 6.0, 7.0]);
    assert!((0.0..1.0).contains(&draw(&state, &[]).unwrap()));
    assert_eq!(told(&state, &[1.0]), "1", "only one");
    for wrong in [&[3.0, 2.0][..], &[0.0], &[f64::NAN], &[1.0, 2.0, 3.0]] {
        assert!(draw(&state, wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_seed_is_of_the_call_its_number_and_its_moment() {
    let call = |last: &[u8]| Call::new(Digest::of(b"x"), vec![b"k".to_vec()], vec![last.to_vec()]);
    let digest = Digest::of(b"x");
    let first = seed(digest, &call(b"a"), 5);
    assert_eq!(first, seed(digest, &call(b"a"), 5));
    let others = [
        seed(digest, &call(b"b"), 5),
        seed(digest, &call(b"a"), 6),
        seed(digest, &call(b"a").told_apart([1; 16]), 5),
        seed(digest, &call(b"a").told_apart([2; 16]), 5),
    ];
    for (at, other) in others.iter().enumerate() {
        assert_ne!(*other, first);
        assert!(!others[..at].contains(other));
    }
}

#[test]
fn the_generator_steps_as_lrand48() {
    let state = Cell::new(started(0));
    let drawn: Vec<u32> = (0..3).map(|_| step(&state)).collect();
    assert_eq!(drawn, [366_850_414, 1_610_402_240, 206_956_554]);
}
