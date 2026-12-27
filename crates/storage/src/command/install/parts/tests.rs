use proptest::prelude::*;

use super::{
    BROTLI, BadPart, COMPONENT, CORE_MODULE, Manifest, NESTED, PLAIN, Packed, SECTION, hands, parts,
};
use crate::command::body::Digest;
use crate::command::install::{Sizes, Unmade};

/// What a module starts with.
const MODULE: &[u8] = b"\0asm\x01\0\0\0";
/// The section of a module that holds its code.
const CODE: u8 = 10;

/// The section `id` that holds `held`.
fn section(id: u8, held: &[u8]) -> Vec<u8> {
    let mut section = vec![id];
    let mut size = held.len();
    while size > 0x7f {
        section.push(u8::try_from(size & 0x7f).unwrap() | 0x80);
        size >>= 7;
    }
    section.push(u8::try_from(size).unwrap());
    section.extend_from_slice(held);
    section
}

/// Bytes that no other call with another `seed` gives, and pack badly.
fn noise(seed: u32, length: usize) -> Vec<u8> {
    let mut state = seed;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    })
    .take(length)
    .collect()
}

/// An app of `engine` whose memory holds `image`, `within` a component of
/// its own or not.
fn app(engine: &[u8], image: &[u8], within: Option<()>) -> Vec<u8> {
    let module = [MODULE, &section(CODE, engine), &section(11, image)].concat();
    let component = [COMPONENT, &section(CORE_MODULE, &module)].concat();
    match within {
        Some(()) => [COMPONENT, &section(NESTED, &component)].concat(),
        None => component,
    }
}

#[test]
fn apps_of_one_engine_share_its_parts_wherever_it_lies() {
    let engine = noise(1, Packed::PART + SECTION);
    let one = app(&engine, &noise(2, 100), None);
    let other = app(&engine, &noise(3, 3 * SECTION), Some(()));
    let engine: Vec<&[u8]> = engine.chunks(Packed::PART).collect();
    for app in [&one, &other] {
        let parts = parts(app);
        assert_eq!(parts.concat(), *app, "together the body");
        assert!(parts.windows(2).any(|pair| pair == engine), "its own parts");
    }
}

#[test]
fn a_manifest_names_a_body_and_its_parts() {
    let body = app(&noise(1, 2 * SECTION), b"image", None);
    let (manifest, cut) = Manifest::of(&body);
    assert_eq!(manifest.body(), Digest::component(&body));
    assert_eq!(cut, parts(&body));
    let named: Vec<_> = cut.into_iter().map(Digest::component).collect();
    assert!(named.len() > 1);
    assert_eq!(manifest.parts(), named);
}

#[test]
fn a_manifest_picks_the_parts_wanted_each_once() {
    let [one, two] = [1, 2].map(|byte| vec![byte; Packed::PART]);
    let body = [one.as_slice(), &two, &one, b"end"].concat();
    let (manifest, cut) = Manifest::of(&body);
    let [first, second, end] = [&one, &two, b"end".as_slice()].map(Digest::component);
    let picked = manifest.pick(&cut, &[first, end].into());
    assert_eq!(picked, [(first, one.as_slice()), (end, b"end")]);
    assert!(manifest.pick(&cut, &[].into()).is_empty());
    assert_eq!(manifest.pick(&cut, &[second].into()).len(), 1);
}

#[test]
fn a_manifest_makes_its_own_body_of_no_more_than_one_may_hold() {
    let body = vec![1; 2 * Packed::PART];
    let (manifest, parts) = Manifest::of(&body);
    let packed = Packed::each(&parts);
    let make = |chosen: &[Packed], most: usize| {
        let sizes: Sizes = format!("body {most} code 1 functions 1 globals 1")
            .parse()
            .unwrap();
        manifest.make(chosen.to_vec(), &sizes)
    };
    let whole = body.len();
    assert!(make(&packed, whole) == Ok(body), "at most");
    assert!(matches!(make(&packed, whole - 1), Err(Unmade::Large(_))));
    let other = Err(Unmade::Other(manifest.body()));
    assert!(make(&packed[1..], whole) == other, "a part short");
    let bad = [Packed::kept(b"")];
    assert_eq!(make(&bad, whole), Err(Unmade::Part(BadPart)));
}

#[test]
fn a_body_is_cut_around_the_sections_that_are_large_enough() {
    let cut = |length| {
        let body = app(&noise(1, length), b"image", None);
        parts(&body).len()
    };
    // The module is large enough itself, unless it is smaller by far.
    assert_eq!(cut(32_768), 1, "all in one");
    // Ahead of the module, ahead of its code, the code, and past it.
    assert_eq!(cut(SECTION), 4);
    // With no more ahead of the code than of the module.
    assert_eq!(cut(SECTION - 1), 2);
}

#[test]
fn what_lies_too_deep_or_in_no_component_is_not_cut_around() {
    let code = noise(1, 2 * SECTION);
    let module = [MODULE, &section(CODE, &code)].concat();
    assert_eq!(parts(&module).len(), 2, "a module alone, ahead and within");
    let deep = |levels: usize| {
        let mut body = [COMPONENT, &section(CORE_MODULE, &module)].concat();
        for _ in 0..levels {
            body = [COMPONENT, &section(NESTED, &body)].concat();
        }
        parts(&body).iter().any(|part| **part == *code)
    };
    assert!(deep(0) && deep(1), "as deep as an app's lies");
    assert!(!deep(2), "no deeper");
    // A custom section of a module may hold what reads as a component.
    let hidden = [MODULE, &section(CORE_MODULE, &module)].concat();
    assert!(!parts(&hidden).iter().any(|part| **part == *code));
}

#[test]
fn a_part_packs_smaller_or_goes_as_it_is() {
    let like = vec![7; Packed::PART];
    let packed = Packed::new(&like);
    assert!(packed.bytes().len() < 100, "{packed:?}");
    assert_eq!(packed.bytes()[0], BROTLI);
    assert_eq!(packed.unpack(), Ok(like));
    let noisy = noise(5, 64);
    let kept = Packed::new(&noisy);
    assert_eq!(kept, Packed::plain(&noisy));
    assert_eq!(
        kept.bytes(),
        [&[PLAIN, 64, 0, 0, 0], noisy.as_slice()].concat()
    );
    assert_eq!(kept.unpack(), Ok(noisy));
    assert_eq!(format!("{kept:?}"), "Packed(69 bytes)");
    assert_eq!((kept.length(), packed.length()), (Ok(64), Ok(Packed::PART)));
}

#[test]
fn what_unpacks_to_no_part_is_told() {
    let long = vec![0; Packed::PART + 1];
    let whole = Packed::new(&[7; 100]);
    let cut_short = whole.bytes()[..8].to_vec();
    let says = |length: u8| {
        let mut bytes = whole.bytes().to_vec();
        bytes[1] = length;
        Packed::kept(&bytes)
    };
    assert_eq!(says(100), whole);
    for bad in [
        Packed::kept(b""),
        Packed::kept(&[2, 1, 0, 0, 0, 1]),
        Packed::kept(&[PLAIN, 1, 0]),
        says(99),
        says(101),
        Packed::plain(b""),
        Packed::new(b""),
        Packed::plain(&long),
        Packed::new(&long),
        Packed::kept(&cut_short),
    ] {
        assert_eq!(bad.unpack(), Err(BadPart), "{bad:?}");
        let parts = vec![Packed::plain(b"good"), bad];
        assert_eq!(Packed::whole(parts), Err(BadPart));
    }
    assert!(Packed::plain(&long[1..]).unpack().is_ok(), "the longest");
    assert!(Packed::new(&long[1..]).unpack().is_ok(), "packed too");
}

#[test]
fn parts_packed_side_by_side_stay_in_order() {
    let parts: Vec<Vec<u8>> = (1..40).map(|n| vec![n; usize::from(n)]).collect();
    let slices: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    let packed = Packed::each(&slices);
    assert_eq!(packed.len(), parts.len());
    assert_eq!(Packed::whole(packed), Ok(parts.concat()));
    assert_eq!(Packed::each(&[]), []);
    assert_eq!(Packed::whole(Vec::new()), Ok(Vec::new()));
}

#[test]
fn parts_are_packed_on_as_many_threads_as_there_are_and_the_machine_has() {
    let most = oleaph_hands::most().get();
    for (parts, threads) in [(0, 1), (1, 1), (most, most), (most + 1, most)] {
        assert_eq!(hands(parts).get(), threads, "{parts} parts");
    }
}

proptest! {
    #[test]
    fn any_bytes_are_cut_into_parts_that_make_them(
        head in prop::sample::select(vec![COMPONENT, MODULE, b""]),
        bytes in prop::collection::vec(any::<u8>(), 0..64),
        length in 0..3 * SECTION,
    ) {
        let body = [head, &bytes, &section(CORE_MODULE, &noise(9, length)), &bytes].concat();
        let parts = parts(&body);
        prop_assert!(parts.iter().all(|part| (1..=Packed::PART).contains(&part.len())));
        prop_assert_eq!(parts.concat(), body);
    }

    #[test]
    fn a_part_survives_packing(part in prop::collection::vec(0..4_u8, 1..500)) {
        let packed = Packed::kept(Packed::new(&part).bytes());
        prop_assert_eq!(packed.unpack(), Ok(part));
    }
}
