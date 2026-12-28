use proptest::prelude::*;

use std::collections::BTreeMap;
use std::convert::Infallible;

use brotli::enc::BrotliEncoderParams;
use oleaph_codec::{DecodeError, Reader};

use super::{
    BROTLI, Backed, BadPart, COMPONENT, CORE_MODULE, Lacked, Manifest, NESTED, OVER, PLAIN, Packed,
    QUALITY, SECTION, Unpacked, WINDOW, WINDOW_OVER, deflated, hands, parts,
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

//= docs/apps.md#install-an-app
//# Apps built on the same engine, as all JavaScript apps are, share the parts
//# that hold it: they are kept once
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

/// `parts`, to be packed over none.
fn unpaired<'body>(parts: &[&'body [u8]]) -> Vec<Unpacked<'body>> {
    let digests: Vec<_> = parts.iter().map(|part| Digest::component(part)).collect();
    let wanted: Vec<_> = digests
        .iter()
        .map(|part| Lacked::new(*part, None))
        .collect();
    Manifest::new(Digest::component(b""), digests).pick(parts, &wanted, &BTreeMap::new())
}

/// `packed` with `base`, whatever it says it is over.
fn backed(packed: &Packed, base: Option<&Packed>) -> Backed {
    let found = Backed::found(packed.clone(), |_| Ok::<_, Infallible>(base.cloned()));
    let Ok(found) = found;
    found.expect("a base")
}

/// `packed`, each over none.
fn alone(packed: &[Packed]) -> Vec<Backed> {
    packed.iter().map(|part| backed(part, None)).collect()
}

#[test]
fn a_manifest_picks_the_parts_wanted_each_once() {
    let [one, two] = [1, 2].map(|byte| vec![byte; Packed::PART]);
    let body = [one.as_slice(), &two, &one, b"end"].concat();
    let (manifest, cut) = Manifest::of(&body);
    let [first, second, end] = [&one, &two, b"end".as_slice()].map(Digest::component);
    let bases: BTreeMap<_, _> = [(second, Packed::new(&two))].into();
    let picked = |wanted: &[Lacked]| -> Vec<(Lacked, &[u8], Option<Digest>)> {
        let picked = manifest.pick(&cut, wanted, &bases);
        let told = picked.into_iter();
        told.map(|part| (part.lacked(), part.part, part.base.map(|(base, _)| base)))
            .collect()
    };
    let over = Lacked::new(first, Some(second));
    let past = Lacked::new(end, Some(end));
    let stray = Lacked::new(Digest::component(b"stray"), None);
    assert_eq!(
        picked(&[over, past, stray, Lacked::new(first, None)]),
        [
            (over, one.as_slice(), Some(second)),
            (past, b"end".as_slice(), None)
        ],
        "a base only as far as it is at hand"
    );
    assert!(picked(&[]).is_empty());
}

#[test]
fn a_manifest_makes_its_own_body_of_no_more_than_one_may_hold() {
    let body = vec![1; 2 * Packed::PART];
    let (manifest, parts) = Manifest::of(&body);
    let packed: Vec<_> = parts.iter().map(|part| Packed::new(part)).collect();
    let make = |chosen: &[Packed], most: usize| {
        let sizes: Sizes = format!("body {most} code 1 functions 1 globals 1")
            .parse()
            .unwrap();
        manifest.make(alone(chosen), &sizes)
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
    // Long enough for one over it to be worth it.
    let noisy = Packed::plain(&noise(1, 200));
    let cut_short = whole.bytes()[..8].to_vec();
    let says = |length: u8| {
        let mut bytes = whole.bytes().to_vec();
        bytes[1] = length;
        Packed::kept(&bytes)
    };
    assert_eq!(says(100), whole);
    for bad in [
        Packed::kept(b""),
        Packed::kept(&[3, 1, 0, 0, 0, 1]),
        Packed::over(&[8; 100], (Digest::component(&[8; 99]), &noisy)),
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
        let parts = [Packed::plain(b"good"), bad];
        let parts = parts
            .iter()
            .map(|part| backed(part, Some(&whole)))
            .collect();
        assert_eq!(Backed::whole(parts), Err(BadPart));
    }
    assert!(Packed::plain(&long[1..]).unpack().is_ok(), "the longest");
    assert!(Packed::new(&long[1..]).unpack().is_ok(), "packed too");
}

//= docs/apps.md#install-an-app
//# Where the version before has another part in the same place, the new one is
//# packed over it
#[test]
fn a_part_packs_over_the_one_it_replaces() {
    let before = noise(1, Packed::PART);
    let mut part = before.clone();
    part[SECTION] ^= 1;
    part.rotate_left(100);
    let (named, base) = (Digest::component(&before), Packed::new(&before));
    let over = Packed::over(&part, (named, &base));
    assert!(over.bytes().len() < 300, "{over:?}");
    assert_eq!((over.bytes()[0], over.base()), (OVER, Some(named)));
    assert_eq!(over.length(), Ok(Packed::PART));
    assert_eq!(backed(&over, Some(&base)).unpack(), Ok(part.clone()));
    assert_eq!(base.base(), None);
    // Alone it is none, nor over another, nor over one that is over one.
    assert_eq!(over.unpack(), Err(BadPart));
    let other = Packed::new(&noise(2, Packed::PART));
    assert_eq!(backed(&over, Some(&other)).unpack(), Err(BadPart));
    let again = Packed::over(&before, (Digest::component(&part), &Packed::new(&part)));
    assert_eq!(backed(&again, Some(&over)).unpack(), Err(BadPart));
    let found = Backed::found(over.clone(), |digest| {
        assert_eq!(digest, named);
        Ok::<_, Infallible>(None)
    });
    assert_eq!(found, Ok(None), "without it");
    let failing = Backed::found(over, |_| Err("lost"));
    assert_eq!(failing, Err("lost"));
}

#[test]
fn a_part_too_far_from_the_one_before_packs_over_none() {
    let before = noise(1, 1_000);
    let base = (Digest::component(&before), &Packed::new(&before));
    let part = |kept: usize| [&before[..kept], &noise(2, 1_000 - kept)].concat();
    assert_eq!(Packed::over(&part(900), base).base(), Some(base.0));
    let far = part(300);
    assert_eq!(Packed::over(&far, base), Packed::new(&far));
    let broken = (base.0, &Packed::kept(b""));
    assert_eq!(Packed::over(&before, broken), Packed::new(&before));
}

#[test]
fn a_part_packs_over_one_if_that_halves_both() {
    // With more to it than the one before, that is the smaller; else it is.
    for more in [100, 0] {
        let mut twice = 0;
        for length in 60..200 {
            let before = noise(1, length);
            let base = (Digest::component(&before), &Packed::plain(&before));
            let part = [&before[1..], &vec![b'x'; more + 1]].concat();
            let packed = deflated(&part, WINDOW_OVER, &before).unwrap();
            // Ahead of it go the way, the length and the digest.
            let mut over = vec![OVER, 0, 0, 0, 0];
            base.0.encode(&mut over);
            let over = over.len() + packed.len();
            let whole = base.1.bytes().len().min(part.len());
            let chosen = Packed::over(&part, base).base().is_some();
            assert_eq!(chosen, over * 2 < whole, "{over} of {whole}");
            twice += usize::from(over * 2 == whole);
        }
        assert!(twice > 0, "one that is half as large was among them");
    }
    let before = noise(1, 1_000);
    let base = (Digest::component(&before), &Packed::new(&before));
    let little = Packed::over(b"little", base);
    assert_eq!(little, Packed::new(b"little"), "no gain in it");
}

/// `part` as Brotli packs it by `params`.
fn by(params: &BrotliEncoderParams, part: &[u8]) -> Vec<u8> {
    let mut packed = Vec::new();
    let _written = brotli::BrotliCompress(&mut &*part, &mut packed, params).unwrap();
    packed
}

#[test]
fn a_part_packs_as_hard_and_as_far_back_as_was_settled() {
    // Words that come again, of a part as long as one may be.
    let words = noise(1, 4_096);
    let words: Vec<&[u8]> = words.chunks(16).collect();
    let part: Vec<u8> = noise(2, Packed::PART >> 4)
        .iter()
        .flat_map(|word| words[usize::from(*word)].iter().copied())
        .collect();
    let settled = BrotliEncoderParams {
        quality: QUALITY,
        lgwin: WINDOW,
        ..BrotliEncoderParams::default()
    };
    let packed = deflated(&part, WINDOW, &[]).unwrap();
    assert!(packed == by(&settled, &part), "as settled");
    let plain = BrotliEncoderParams::default();
    for other in [
        BrotliEncoderParams {
            quality: plain.quality,
            ..settled.clone()
        },
        BrotliEncoderParams {
            lgwin: plain.lgwin,
            ..settled
        },
    ] {
        assert!(packed != by(&other, &part), "{other:?}");
    }
}

/// The digest of a part called `name`.
fn named(name: char) -> Digest {
    Digest::component(name.to_string().as_bytes())
}

/// What is lacking of the parts `wanted` where those of `held` are held and
/// the version before has `before`, as pairs of names: `.` where there is
/// no base. `*` lies whole in no part known.
fn lacked(wanted: &str, before: &str, held: &str) -> String {
    let digests = |names: &str| -> Vec<Digest> { names.chars().map(named).collect() };
    let held = digests(held);
    let told = Lacked::of(
        &digests(wanted),
        &digests(before),
        |part| held.contains(&part),
        |part| (part != named('*')).then_some(part),
    );
    let name = |digest: Digest| {
        let mut names = wanted.chars().chain(before.chars());
        names.find(|name| named(*name) == digest).unwrap()
    };
    let pairs = told.into_iter();
    pairs
        .flat_map(|part| [name(part.part()), part.base().map_or('.', name)])
        .collect()
}

#[test]
fn a_part_lacking_is_paired_with_the_one_it_replaces() {
    assert_eq!(lacked("abc", "", ""), "a.b.c.", "a first version");
    assert_eq!(lacked("aXcY", "abcd", "abcd"), "XbYd");
    assert_eq!(lacked("abc", "abc", "abc"), "");
    // One put in, or taken out, moves none past the next they share.
    assert_eq!(lacked("aXYcZ", "abcd", "abcd"), "XbY.Zd");
    assert_eq!(lacked("aXdZ", "abcde", "abcde"), "XbZe");
    // An engine another app has, where the version before had its own.
    assert_eq!(lacked("aEX", "abc", "abcE"), "Xb");
    // None twice, nor past the last, nor over what is whole nowhere.
    assert_eq!(lacked("XXY", "abc", ""), "XaYc");
    assert_eq!(lacked("XYZ", "a", "a"), "XaY.Z.");
    assert_eq!(lacked("XY", "*b", ""), "X.Yb");
}

#[test]
fn what_is_lacking_survives_its_encoding() {
    for part in [
        Lacked::new(named('a'), None),
        Lacked::new(named('a'), Some(named('b'))),
    ] {
        let mut bytes = Vec::new();
        part.encode(&mut bytes);
        assert_eq!(Lacked::decode(&mut Reader::new(&bytes)), Ok(part));
        let last = bytes.len() - 1;
        let short = Lacked::decode(&mut Reader::new(&bytes[..last]));
        assert_eq!(short, Err(DecodeError::Truncated));
    }
    let mut bytes = Vec::new();
    named('a').encode(&mut bytes);
    bytes.push(2);
    let other = Lacked::decode(&mut Reader::new(&bytes));
    assert_eq!(other, Err(DecodeError::Tag(2)));
}

#[test]
fn parts_packed_side_by_side_stay_in_order() {
    let parts: Vec<Vec<u8>> = (1..40).map(|n| vec![n; usize::from(n)]).collect();
    let slices: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    let packed = Packed::each(&unpaired(&slices));
    assert_eq!(packed.len(), parts.len());
    assert_eq!(Backed::whole(alone(&packed)), Ok(parts.concat()));
    assert_eq!(Packed::each(&[]), []);
    assert_eq!(Backed::whole(Vec::new()), Ok(Vec::new()));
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
