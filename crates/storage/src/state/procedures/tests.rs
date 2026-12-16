use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

use super::Procedures;
use crate::command::call::Digest;

proptest! {
    #[test]
    fn procedures_round_trip(bodies in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..16), 0..4)) {
        let mut procedures = Procedures::EMPTY;
        for body in &bodies {
            procedures.keep(Digest::of(body), body);
        }
        let mut out = Vec::new();
        procedures.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Procedures::decode(&mut reader).unwrap(), procedures);
        prop_assert!(reader.finish().is_ok());
    }
}

#[test]
fn a_body_is_kept_once_under_its_digest() {
    let mut procedures = Procedures::EMPTY;
    procedures.keep(Digest::of(b"a"), b"a");
    procedures.keep(Digest::of(b"a"), b"other");
    assert_eq!(procedures.get(Digest::of(b"a")), Some(&b"a"[..]));
    assert_eq!(procedures.get(Digest::of(b"b")), None);
}

#[test]
fn a_body_whose_digest_is_not_its_own_does_not_decode() {
    let mut procedures = Procedures::EMPTY;
    procedures.keep(Digest::of(b"b"), b"a");
    let mut out = Vec::new();
    procedures.encode(&mut out).unwrap();
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Err(DecodeError::Invalid)
    );
}

#[test]
fn bodies_out_of_order_do_not_decode() {
    let mut out = 2_u32.to_le_bytes().to_vec();
    let (mut first, mut second) = (b"x".to_vec(), b"y".to_vec());
    if Digest::of(&first) < Digest::of(&second) {
        std::mem::swap(&mut first, &mut second);
    }
    for body in [&first, &second] {
        out.extend_from_slice(Digest::of(body).bytes());
        oleaph_codec::put_bytes(&mut out, body).unwrap();
    }
    assert_eq!(
        Procedures::decode(&mut Reader::new(&out)),
        Err(DecodeError::Invalid)
    );
}
