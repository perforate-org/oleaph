//! Canister signatures: a canister signs by certifying a hash tree that
//! holds `/sig/<SHA-256 of seed>/<SHA-256 of payload>`, and the subnet's
//! certificate vouches for the canister's certified data.

use crate::Principal;
use sha2::{Digest as _, Sha256};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::ic::Rejection;
use crate::ic::cbor::{Described, Item};
use crate::ic::certificate::{Certificate, RootKey, Signer};
use crate::ic::tree::{HashTree, Lookup};

/// The algorithm identifier of a canister signature key: OID
/// 1.3.6.1.4.1.56387.1.2, with no parameters.
const ALGORITHM: [u8; 14] = [
    0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xb8, 0x43, 0x01, 0x02,
];

/// The longest seed a key may have. Internet Identity's seeds are
/// 32-byte hashes; the bound keeps every key's DER lengths in two bytes.
pub const MAX_SEED_LEN: usize = 1024;

/// The subnet type whose certificates do not count for canister
/// signatures.
const CLOUD_ENGINE: &[u8] = b"cloud_engine";

/// A canister's public key for signing: the canister and a seed it
/// chose, such as a hash naming one of Internet Identity's users.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CanisterKey {
    canister: Principal,
    seed: Vec<u8>,
}

impl CanisterKey {
    /// The key of `canister` with `seed`, or `None` when the seed is
    /// longer than [`MAX_SEED_LEN`].
    #[must_use]
    pub fn new(canister: Principal, seed: Vec<u8>) -> Option<Self> {
        (seed.len() <= MAX_SEED_LEN).then_some(Self { canister, seed })
    }

    /// The key in its DER encoding, a `SubjectPublicKeyInfo` whose bit
    /// string holds the canister's length, the canister and the seed; or
    /// `None` when `der` is not exactly that.
    #[must_use]
    pub fn from_der(der: &[u8]) -> Option<Self> {
        // Anything after the elements, or a length not in its shortest
        // form, makes the key write back differently.
        let (info, _) = element(0x30, der)?;
        let (bits, _) = element(0x03, info.strip_prefix(ALGORITHM.as_slice())?)?;
        let (&len, rest) = bits.strip_prefix(&[0])?.split_first()?;
        let (canister, seed) = rest.split_at_checked(usize::from(len))?;
        let key = Self::new(Principal::from_bytes(canister)?, seed.to_vec())?;
        (key.to_der() == der).then_some(key)
    }

    /// Its DER encoding.
    #[must_use]
    pub fn to_der(&self) -> Vec<u8> {
        let canister = self.canister.as_bytes();
        let mut content = vec![0];
        content.extend(u8::try_from(canister.len()));
        content.extend(canister);
        content.extend(&self.seed);
        let mut info = ALGORITHM.to_vec();
        info.extend(header(0x03, content.len()));
        info.extend(content);
        let mut der = header(0x30, info.len());
        der.extend(info);
        der
    }

    /// The canister that signs.
    #[must_use]
    pub const fn canister(&self) -> Principal {
        self.canister
    }

    /// The seed.
    #[must_use]
    pub fn seed(&self) -> &[u8] {
        &self.seed
    }

    /// Checks that `signature` is the canister's signature on `payload`,
    /// the domain separator and message together, in a certificate that
    /// leads to `root`.
    ///
    /// # Errors
    ///
    /// The [`Rejection`] says what is wrong.
    pub fn verify(
        &self,
        payload: &[u8],
        signature: &[u8],
        root: &RootKey,
    ) -> Result<(), Rejection> {
        let item = Item::decode(signature)?;
        if item.is_described() == Described::No {
            return Err(Rejection::Malformed);
        }
        let mut fields = item.described().into_fields()?;
        let certificate = Certificate::decode(fields.require("certificate")?.bytes()?)?;
        let tree = HashTree::from_item(fields.require("tree")?)?;
        if !tree.is_well_formed() {
            return Err(Rejection::BadlyFormedTree);
        }
        let seed = Sha256::digest(&self.seed);
        let message = Sha256::digest(payload);
        match tree.lookup(&[b"sig", &seed, &message]) {
            Lookup::Found(b"") => {}
            Lookup::Found(_) | Lookup::Absent | Lookup::Unknown | Lookup::Error => {
                return Err(Rejection::NotSigned);
            }
        }
        match certificate.certified_data(&self.canister) {
            Lookup::Found(data) if data == tree.digest() => {}
            Lookup::Found(_) | Lookup::Absent | Lookup::Unknown | Lookup::Error => {
                return Err(Rejection::NotCertified);
            }
        }
        match certificate.verify(root, &self.canister)? {
            Signer::Root => Ok(()),
            Signer::Subnet {
                kind: Lookup::Found(kind),
            } if kind != CLOUD_ENGINE => Ok(()),
            Signer::Subnet { .. } => Err(Rejection::SubnetType),
        }
    }
}

verus! {

/// What proofs take of canister signatures.
#[cfg(verus_keep_ghost)]
mod trusted {
    use crate::ic::{CanisterKey, Rejection, RootKey};

    #[verifier::external_type_specification]
    #[verifier::external_body]
    pub struct ExCanisterKey(CanisterKey);

    #[verifier::external_type_specification]
    #[verifier::external_body]
    pub struct ExRootKey(RootKey);

    #[verifier::external_type_specification]
    #[verifier::external_body]
    pub struct ExRejection(Rejection);
}

/// Whether `signature` is the canister key `key`'s over `payload` under
/// the root key `root`, in proofs: what [`CanisterKey::verify`] answers,
/// of which nothing is known.
pub uninterp spec fn certified(key: CanisterKey, payload: Seq<u8>, signature: Seq<u8>, root: RootKey) -> bool;

pub assume_specification[ CanisterKey::verify ](
    key: &CanisterKey,
    payload: &[u8],
    signature: &[u8],
    root: &RootKey,
) -> (valid: Result<(), Rejection>)
    ensures
        valid is Ok <==> certified(*key, payload@, signature@, *root),
;

} // verus!

/// A DER element's tag and length, for contents of `len` bytes, which
/// [`MAX_SEED_LEN`] keeps under 65,536.
fn header(tag: u8, len: usize) -> Vec<u8> {
    match (u8::try_from(len), u16::try_from(len)) {
        (Ok(short), _) if short < 0x80 => vec![tag, short],
        (Ok(byte), _) => vec![tag, 0x81, byte],
        (Err(_), Ok(long)) => {
            let [high, low] = long.to_be_bytes();
            vec![tag, 0x82, high, low]
        }
        (Err(_), Err(_)) => vec![tag],
    }
}

/// The contents of the DER element with `tag` at the front of `der`, and
/// what follows it.
fn element(tag: u8, der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&found, rest) = der.split_first()?;
    if found != tag {
        return None;
    }
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = match first {
        0..=0x7f => (usize::from(first), rest),
        0x81 => {
            let (&len, rest) = rest.split_first()?;
            (usize::from(len), rest)
        }
        0x82 => {
            let (len, rest) = rest.split_first_chunk::<2>()?;
            (usize::from(u16::from_be_bytes(*len)), rest)
        }
        _ => return None,
    };
    rest.split_at_checked(len)
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::Principal;
    use proptest::prelude::*;
    use sha2::{Digest as _, Sha256};

    use super::{CanisterKey, MAX_SEED_LEN, element, header};
    use crate::ic::Rejection;
    use crate::ic::bls::tests::TestSigner;
    use crate::ic::cbor::tests::{bytes, described, map};
    use crate::ic::certificate::tests::{certificate, ranges};
    use crate::ic::tree::HashTree;
    use crate::ic::tree::tests::{encode, fork, labeled};

    const PAYLOAD: &[u8] = b"\x1aic-request-auth-delegation payload";

    fn canister() -> Principal {
        // Internet Identity's canister.
        "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap()
    }

    fn key() -> CanisterKey {
        CanisterKey::new(canister(), vec![7; 32]).unwrap()
    }

    /// The canister's tree of signatures, holding `payload`'s.
    fn signatures(seed: &[u8], payload: &[u8]) -> (Vec<u8>, Vec<u8>) {
        (
            Sha256::digest(seed).to_vec(),
            Sha256::digest(payload).to_vec(),
        )
    }

    fn sig_tree<'a>(seed: &'a [u8], message: &'a [u8], leaf: &'a [u8]) -> HashTree<'a> {
        labeled(
            b"sig",
            labeled(seed, labeled(message, HashTree::Leaf(leaf))),
        )
    }

    /// A signature: the certificate the subnet signed and the canister's
    /// tree.
    fn signature(certificate: &[u8], tree: &HashTree<'_>) -> Vec<u8> {
        described(&map(&[
            ("certificate", bytes(certificate)),
            ("tree", encode(tree)),
        ]))
    }

    /// The subnet's tree certifying `data` for `canister`.
    fn state<'a>(canister: &'a Principal, data: &'a [u8]) -> HashTree<'a> {
        fork(
            labeled(
                b"canister",
                labeled(
                    canister.as_bytes(),
                    labeled(b"certified_data", HashTree::Leaf(data)),
                ),
            ),
            labeled(b"time", HashTree::Leaf(b"\x01")),
        )
    }

    /// `key`'s canister signature on `payload`, certified by the root
    /// subnet of `root`.
    pub(crate) fn sign(key: &CanisterKey, payload: &[u8], root: &TestSigner) -> Vec<u8> {
        let (seed, message) = signatures(key.seed(), payload);
        let tree = sig_tree(&seed, &message, b"");
        let digest = tree.digest();
        let canister = key.canister();
        signature(&certificate(&state(&canister, &digest), root, None), &tree)
    }

    /// The root subnet's delegation to subnet `s` of `kind`.
    fn delegation(
        root: &TestSigner,
        subnet: &TestSigner,
        kind: Option<&[u8]>,
        canister: &Principal,
    ) -> Vec<u8> {
        let key = subnet.key().to_der();
        let listed = ranges(&[(canister, canister)]);
        let mut entries = vec![labeled(b"public_key", HashTree::Leaf(&key))];
        if let Some(kind) = kind {
            entries.push(labeled(b"type", HashTree::Leaf(kind)));
        }
        let tree = fork(
            labeled(
                b"canister_ranges",
                labeled(b"s", labeled(b"\x00", HashTree::Leaf(&listed))),
            ),
            labeled(
                b"subnet",
                labeled(b"s", entries.into_iter().reduce(fork).unwrap()),
            ),
        );
        certificate(&tree, root, None)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn a_signature_changed_or_cut_anywhere_does_not_verify(
            at in any::<prop::sample::Index>(),
            change in 1_u8..,
        ) {
            let (root, subnet) = (TestSigner::new(21), TestSigner::new(22));
            let key = key();
            let (seed, message) = signatures(key.seed(), PAYLOAD);
            let tree = sig_tree(&seed, &message, b"");
            let digest = tree.digest();
            let canister = key.canister();
            let delegated = delegation(&root, &subnet, Some(b"application"), &canister);
            let certified =
                certificate(&state(&canister, &digest), &subnet, Some((b"s", delegated)));
            let mut signed = signature(&certified, &tree);
            prop_assert_eq!(key.verify(PAYLOAD, &signed, &root.root()), Ok(()));
            let at = at.index(signed.len());
            prop_assert!(key.verify(PAYLOAD, &signed[..at], &root.root()).is_err(), "cut at {}", at);
            signed[at] ^= change;
            prop_assert!(key.verify(PAYLOAD, &signed, &root.root()).is_err(), "changed at {}", at);
        }
    }

    #[test]
    fn a_canister_s_signature_verifies_through_the_root_subnet() {
        let root = TestSigner::new(21);
        let key = key();
        let (seed, message) = signatures(key.seed(), PAYLOAD);
        let tree = sig_tree(&seed, &message, b"");
        let digest = tree.digest();
        let canister = key.canister();
        let signed = signature(&certificate(&state(&canister, &digest), &root, None), &tree);
        assert_eq!(key.verify(PAYLOAD, &signed, &root.root()), Ok(()), "signed");
        assert_eq!(
            key.verify(b"another", &signed, &root.root()),
            Err(Rejection::NotSigned),
            "another payload"
        );
        let other = CanisterKey::new(canister, vec![8; 32]).unwrap();
        assert_eq!(
            other.verify(PAYLOAD, &signed, &root.root()),
            Err(Rejection::NotSigned),
            "another seed"
        );
        let elsewhere =
            CanisterKey::new(Principal::from_bytes(&[1]).unwrap(), vec![7; 32]).unwrap();
        assert_eq!(
            elsewhere.verify(PAYLOAD, &signed, &root.root()),
            Err(Rejection::NotCertified),
            "another canister"
        );
        assert_eq!(
            key.verify(PAYLOAD, &signed, &TestSigner::new(22).root()),
            Err(Rejection::Forged),
            "another root"
        );
    }

    #[test]
    fn a_canister_s_signature_verifies_through_its_subnet() {
        let root = TestSigner::new(21);
        let subnet = TestSigner::new(23);
        let key = key();
        let canister = key.canister();
        let (seed, message) = signatures(key.seed(), PAYLOAD);
        let tree = sig_tree(&seed, &message, b"");
        let digest = tree.digest();
        for (kind, expected) in [
            (Some(b"application".as_slice()), Ok(())),
            (Some(b"system".as_slice()), Ok(())),
            (Some(b"cloud_engine".as_slice()), Err(Rejection::SubnetType)),
            (None, Err(Rejection::SubnetType)),
        ] {
            let delegated = delegation(&root, &subnet, kind, &canister);
            let signed = signature(
                &certificate(&state(&canister, &digest), &subnet, Some((b"s", delegated))),
                &tree,
            );
            assert_eq!(
                key.verify(PAYLOAD, &signed, &root.root()),
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_signature_leaf_must_be_empty_and_certified() {
        let root = TestSigner::new(21);
        let key = key();
        let canister = key.canister();
        let (seed, message) = signatures(key.seed(), PAYLOAD);
        let full = sig_tree(&seed, &message, b"x");
        let certified = full.digest();
        let empty = sig_tree(&seed, &message, b"");
        let unordered = fork(empty.clone(), labeled(b"a", HashTree::Empty));
        for (tree, expected, why) in [
            (&full, Rejection::NotSigned, "a value"),
            (&empty, Rejection::NotCertified, "another tree"),
            (&unordered, Rejection::BadlyFormedTree, "unordered"),
        ] {
            let signed = signature(
                &certificate(&state(&canister, &certified), &root, None),
                tree,
            );
            assert_eq!(
                key.verify(PAYLOAD, &signed, &root.root()),
                Err(expected),
                "{why}"
            );
        }
    }

    #[test]
    fn signatures_must_be_self_described_cbor() {
        let root = TestSigner::new(21);
        let key = key();
        let canister = key.canister();
        let (seed, message) = signatures(key.seed(), PAYLOAD);
        let tree = sig_tree(&seed, &message, b"");
        let digest = tree.digest();
        let cert = certificate(&state(&canister, &digest), &root, None);
        let untagged = map(&[("certificate", bytes(&cert)), ("tree", encode(&tree))]);
        assert_eq!(
            key.verify(PAYLOAD, &untagged, &root.root()),
            Err(Rejection::Malformed),
            "untagged"
        );
        assert_eq!(
            key.verify(PAYLOAD, &[], &root.root()),
            Err(Rejection::Malformed),
            "empty"
        );
    }

    #[test]
    fn keys_read_back_from_der() {
        for seed in [vec![], vec![7; 32], vec![1; 200], vec![2; MAX_SEED_LEN]] {
            let key = CanisterKey::new(canister(), seed).unwrap();
            let der = key.to_der();
            assert_eq!(CanisterKey::from_der(&der), Some(key), "{}", der.len());
            assert_eq!(
                CanisterKey::from_der(&der[..der.len() - 1]),
                None,
                "truncated"
            );
            let mut longer = der.clone();
            longer.push(0);
            assert_eq!(CanisterKey::from_der(&longer), None, "trailing");
        }
        assert_eq!(
            CanisterKey::new(canister(), vec![0; MAX_SEED_LEN + 1]),
            None,
            "too long a seed"
        );
    }

    #[test]
    fn internet_identity_s_keys_read_as_they_are_written() {
        // The DER that agent-js writes for canister rdmx6-jaaaa-aaaaa-aaadq-cai
        // and a 32-byte seed of sevens.
        let mut der = vec![
            0x30, 0x3c, 0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xb8, 0x43,
            0x01, 0x02,
        ];
        der.extend([
            0x03, 0x2c, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x01, 0x01,
        ]);
        der.extend([7; 32]);
        assert_eq!(CanisterKey::from_der(&der), Some(key()), "read");
        assert_eq!(key().to_der(), der, "written");
    }

    #[test]
    fn non_canonical_der_is_refused() {
        let der = key().to_der();
        let mut long_form = vec![0x30, 0x81];
        long_form.extend(&der[1..]);
        assert_eq!(CanisterKey::from_der(&long_form), None, "long-form length");
        let mut bits = der.clone();
        bits[18] = 1;
        assert_eq!(CanisterKey::from_der(&bits), None, "unused bits");
        let mut tag = der;
        tag[0] = 0x31;
        assert_eq!(CanisterKey::from_der(&tag), None, "a set");
    }

    #[test]
    fn der_lengths_take_one_two_or_three_bytes() {
        assert_eq!(header(0x30, 0x7f), [0x30, 0x7f], "short");
        assert_eq!(header(0x30, 0x80), [0x30, 0x81, 0x80], "one byte");
        assert_eq!(header(0x30, 0x100), [0x30, 0x82, 0x01, 0x00], "two bytes");
        assert_eq!(
            element(0x30, &[0x30, 0x81, 0x01, 9]),
            Some(([9].as_slice(), [].as_slice())),
            "one byte"
        );
        assert_eq!(
            element(0x30, &[0x30, 0x82, 0x00, 0x01, 9, 8]),
            Some(([9].as_slice(), [8].as_slice())),
            "two bytes"
        );
        assert_eq!(
            element(0x30, &[0x30, 0x83, 0, 0, 1, 9]),
            None,
            "three bytes"
        );
        assert_eq!(element(0x30, &[0x30]), None, "no length");
        assert_eq!(element(0x30, &[0x30, 2, 9]), None, "short contents");
    }
}
