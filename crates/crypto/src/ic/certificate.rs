//! Certificates: a hash tree whose root a subnet signed, with the root
//! subnet's delegation to that subnet when it is not the root subnet.

use std::fmt;
use std::str::FromStr;

use crate::Principal;
use crate::key::from_hex;

use crate::ic::Rejection;
use crate::ic::bls::BlsKey;
use crate::ic::cbor::Item;
use crate::ic::tree::{HashTree, Lookup};

/// The domain separator a certificate's signature covers, before the
/// tree's root hash.
const STATE_ROOT: &[u8] = b"\x0dic-state-root";

/// The Internet Computer's root public key, which every certificate
/// leads to, directly or through one delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootKey {
    key: BlsKey,
}

impl RootKey {
    /// The Internet Computer mainnet's root key.
    #[must_use]
    pub fn mainnet() -> Self {
        // A valid point, checked by the tests; the fallback cannot happen.
        const MAINNET: [u8; 96] = [
            0x81, 0x4c, 0x0e, 0x6e, 0xc7, 0x1f, 0xab, 0x58, 0x3b, 0x08, 0xbd, 0x81, 0x37, 0x3c,
            0x25, 0x5c, 0x3c, 0x37, 0x1b, 0x2e, 0x84, 0x86, 0x3c, 0x98, 0xa4, 0xf1, 0xe0, 0x8b,
            0x74, 0x23, 0x5d, 0x14, 0xfb, 0x5d, 0x9c, 0x0c, 0xd5, 0x46, 0xd9, 0x68, 0x5f, 0x91,
            0x3a, 0x0c, 0x0b, 0x2c, 0xc5, 0x34, 0x15, 0x83, 0xbf, 0x4b, 0x43, 0x92, 0xe4, 0x67,
            0xdb, 0x96, 0xd6, 0x5b, 0x9b, 0xb4, 0xcb, 0x71, 0x71, 0x12, 0xf8, 0x47, 0x2e, 0x0d,
            0x5a, 0x4d, 0x14, 0x50, 0x5f, 0xfd, 0x74, 0x84, 0xb0, 0x12, 0x91, 0x09, 0x1c, 0x5f,
            0x87, 0xb9, 0x88, 0x83, 0x46, 0x3f, 0x98, 0x09, 0x1a, 0x0b, 0xaa, 0xae,
        ];
        Self::from_bytes(&MAINNET).unwrap_or_else(|| Self {
            key: BlsKey::fallback(),
        })
    }

    /// The root key in its DER encoding, as the Internet Computer's
    /// status endpoint and `dfx ping` give it, or `None` if `der` is not
    /// a BLS12-381 key.
    #[must_use]
    pub fn from_der(der: &[u8]) -> Option<Self> {
        BlsKey::from_der(der).map(|key| Self { key })
    }

    /// The root key from its 96-byte compressed point.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        BlsKey::from_bytes(bytes).map(|key| Self { key })
    }

    /// Its DER encoding.
    #[must_use]
    pub fn to_der(&self) -> Vec<u8> {
        self.key.to_der()
    }
}

/// Text that is not a root key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected `mainnet` or a BLS12-381 root key's DER in hex")]
#[non_exhaustive]
pub struct InvalidRootKey;

impl fmt::Display for RootKey {
    /// Its DER, in lowercase hex.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_der()
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for RootKey {
    type Err = InvalidRootKey;

    /// `mainnet`, or the key's DER in hex, as [`Display`](fmt::Display)
    /// writes it and `dfx ping` shows a local replica's.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text == "mainnet" {
            return Ok(Self::mainnet());
        }
        from_hex(text)
            .and_then(|der| Self::from_der(&der))
            .ok_or(InvalidRootKey)
    }
}

/// A decoded certificate, borrowing from its CBOR.
#[derive(Debug)]
pub(crate) struct Certificate<'a> {
    tree: HashTree<'a>,
    signature: &'a [u8],
    delegation: Option<Box<Delegation<'a>>>,
}

/// The root subnet's word that another subnet's key may certify.
#[derive(Debug)]
struct Delegation<'a> {
    subnet: &'a [u8],
    certificate: Certificate<'a>,
}

/// Who signed a verified certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signer<'c> {
    /// The root subnet, with the root key.
    Root,
    /// Another subnet, of the type the root subnet's certificate gives
    /// for it under `/subnet/<id>/type`.
    Subnet { kind: Lookup<'c> },
}

impl<'a> Certificate<'a> {
    /// Decodes a certificate's CBOR.
    pub(crate) fn decode(bytes: &'a [u8]) -> Result<Self, Rejection> {
        let mut fields = Item::decode(bytes)?.described().into_fields()?;
        let tree = HashTree::from_item(fields.require("tree")?)?;
        let signature = fields.require("signature")?.bytes()?;
        let delegation = fields
            .take("delegation")
            .map(|item| {
                let mut inner = item.into_fields()?;
                let subnet = inner.require("subnet_id")?.bytes()?;
                let certificate = Self::decode(inner.require("certificate")?.bytes()?)?;
                if certificate.delegation.is_some() {
                    return Err(Rejection::NestedDelegation);
                }
                Ok(Box::new(Delegation {
                    subnet,
                    certificate,
                }))
            })
            .transpose()?;
        Ok(Self {
            tree,
            signature,
            delegation,
        })
    }

    /// What the certificate says `canister` has certified.
    pub(crate) fn certified_data(&self, canister: &Principal) -> Lookup<'_> {
        self.tree
            .lookup(&[b"canister", canister.as_bytes(), b"certified_data"])
    }

    /// Checks that the certificate leads to `root`, and, if a subnet
    /// other than the root subnet signed it, that the subnet may speak
    /// for `canister`.
    pub(crate) fn verify(
        &self,
        root: &RootKey,
        canister: &Principal,
    ) -> Result<Signer<'_>, Rejection> {
        let (key, signer) = match &self.delegation {
            None => (root.key, Signer::Root),
            Some(delegation) => {
                let tree = &delegation.certificate.tree;
                delegation.certificate.signed_by(&root.key)?;
                let key = match tree.lookup(&[b"subnet", delegation.subnet, b"public_key"]) {
                    Lookup::Found(der) => BlsKey::from_der(der).ok_or(Rejection::Malformed)?,
                    Lookup::Absent | Lookup::Unknown | Lookup::Error => {
                        return Err(Rejection::NoSubnetKey);
                    }
                };
                if !covers(tree, delegation.subnet, canister)? {
                    return Err(Rejection::OutsideSubnet);
                }
                (
                    key,
                    Signer::Subnet {
                        kind: tree.lookup(&[b"subnet", delegation.subnet, b"type"]),
                    },
                )
            }
        };
        self.signed_by(&key)?;
        Ok(signer)
    }

    /// Checks that the tree is well formed and `key` signed its root.
    fn signed_by(&self, key: &BlsKey) -> Result<(), Rejection> {
        if !self.tree.is_well_formed() {
            return Err(Rejection::BadlyFormedTree);
        }
        let mut message = STATE_ROOT.to_vec();
        message.extend(self.tree.digest());
        if key.verifies(&message, self.signature) {
            Ok(())
        } else {
            Err(Rejection::Forged)
        }
    }
}

/// Whether the canister ranges that `tree` gives `subnet` include
/// `canister`. The ranges are under `/canister_ranges/<subnet>/…` in
/// shards, and under `/subnet/<subnet>/canister_ranges` in older
/// certificates; any certified range that holds the canister is proof
/// enough, so pruned shards do no harm.
fn covers(tree: &HashTree<'_>, subnet: &[u8], canister: &Principal) -> Result<bool, Rejection> {
    let sharded = tree
        .subtree(&[b"canister_ranges", subnet])
        .into_iter()
        .flat_map(HashTree::leaves);
    let whole = match tree.lookup(&[b"subnet", subnet, b"canister_ranges"]) {
        Lookup::Found(ranges) => Some(ranges),
        Lookup::Absent | Lookup::Unknown | Lookup::Error => None,
    };
    let canister = canister.as_bytes();
    for ranges in sharded.chain(whole) {
        for range in Item::decode(ranges)?.described().into_items()? {
            let [first, last] =
                <[Item<'_>; 2]>::try_from(range.into_items()?).map_err(|_| Rejection::Malformed)?;
            if first.bytes()? <= canister && canister <= last.bytes()? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::Principal;

    use super::{Certificate, InvalidRootKey, RootKey, STATE_ROOT, Signer};
    use crate::ic::Rejection;
    use crate::ic::bls::tests::{MAINNET, TestSigner, decode};
    use crate::ic::cbor::Item;
    use crate::ic::cbor::tests::{array, bytes, described, map};
    use crate::ic::tree::HashTree;
    use crate::ic::tree::tests::{encode, fork, labeled};

    // A response to a `read_state` call on mainnet, from agent-rs's tests
    // (Apache-2.0): a certificate from a subnet other than the root
    // subnet, for canister ivg37-qiaaa-aaaab-aaaga-cai, whose delegation
    // gives the subnet's canister ranges in the older, unsharded form.
    const MAINNET_RESPONSE: &[u8] = include_bytes!("../../testdata/delegated-read-state.cbor");

    fn principal(text: &str) -> Principal {
        text.parse().unwrap()
    }

    fn mainnet_certificate() -> &'static [u8] {
        let mut fields = Item::decode(MAINNET_RESPONSE)
            .unwrap()
            .described()
            .into_fields()
            .unwrap();
        fields.require("certificate").unwrap().bytes().unwrap()
    }

    /// A certificate whose `tree` `signer` signed, with `delegation`.
    pub(crate) fn certificate(
        tree: &HashTree<'_>,
        signer: &TestSigner,
        delegation: Option<(&[u8], Vec<u8>)>,
    ) -> Vec<u8> {
        let mut message = STATE_ROOT.to_vec();
        message.extend(tree.digest());
        let mut fields = vec![
            ("tree", encode(tree)),
            ("signature", bytes(&signer.sign(&message))),
        ];
        if let Some((subnet, certificate)) = delegation {
            fields.push((
                "delegation",
                map(&[
                    ("subnet_id", bytes(subnet)),
                    ("certificate", bytes(&certificate)),
                ]),
            ));
        }
        described(&map(&fields))
    }

    /// `ranges` in their CBOR.
    pub(crate) fn ranges(ranges: &[(&Principal, &Principal)]) -> Vec<u8> {
        described(&array(
            &ranges
                .iter()
                .map(|(first, last)| array(&[bytes(first.as_bytes()), bytes(last.as_bytes())]))
                .collect::<Vec<_>>(),
        ))
    }

    #[test]
    fn mainnet_s_certificates_verify() {
        let certificate = Certificate::decode(mainnet_certificate()).unwrap();
        let signer = certificate
            .verify(
                &RootKey::mainnet(),
                &principal("ivg37-qiaaa-aaaab-aaaga-cai"),
            )
            .unwrap();
        assert!(
            matches!(signer, Signer::Subnet { .. }),
            "a subnet signed it"
        );
    }

    #[test]
    fn a_subnet_speaks_only_for_its_own_canisters() {
        let certificate = Certificate::decode(mainnet_certificate()).unwrap();
        assert_eq!(
            certificate
                .verify(
                    &RootKey::mainnet(),
                    &principal("ryjl3-tyaaa-aaaaa-aaaba-cai")
                )
                .err(),
            Some(Rejection::OutsideSubnet),
            "the ledger is on another subnet"
        );
    }

    #[test]
    fn another_root_key_does_not_lead_to_mainnet_s_certificates() {
        let certificate = Certificate::decode(mainnet_certificate()).unwrap();
        assert_eq!(
            certificate
                .verify(
                    &TestSigner::new(3).root(),
                    &principal("ivg37-qiaaa-aaaab-aaaga-cai")
                )
                .err(),
            Some(Rejection::Forged),
            "another root"
        );
    }

    #[test]
    fn root_keys_read_back_from_text() {
        let root = RootKey::mainnet();
        assert_eq!("mainnet".parse(), Ok(root), "by name");
        assert_eq!(root.to_string().parse(), Ok(root), "as hex");
        assert_eq!(root.to_string().len(), 266, "133 bytes");
        assert_eq!(root.to_string().get(..6), Some("308182"), "DER");
        assert_eq!(
            "main".parse::<RootKey>(),
            Err(InvalidRootKey),
            "another name"
        );
        assert_eq!(
            MAINNET.parse::<RootKey>(),
            Err(InvalidRootKey),
            "no DER prefix"
        );
        assert_eq!("3g".parse::<RootKey>(), Err(InvalidRootKey), "not hex");
    }

    #[test]
    fn the_mainnet_root_key_is_the_one_mainnet_uses() {
        let root = RootKey::mainnet();
        assert_eq!(RootKey::from_bytes(&decode(MAINNET)), Some(root), "point");
        assert_eq!(RootKey::from_der(&root.to_der()), Some(root), "DER");
        assert_eq!(RootKey::from_der(&decode(MAINNET)), None, "no DER prefix");
    }

    /// The root subnet's tree for a delegation to `subnet`.
    fn root_tree<'a>(
        subnet: &'a [u8],
        key: &'a [u8],
        sharded: Option<&'a [u8]>,
        whole: Option<&'a [u8]>,
    ) -> HashTree<'a> {
        let mut entries = vec![labeled(b"public_key", HashTree::Leaf(key))];
        if let Some(whole) = whole {
            entries.insert(0, labeled(b"canister_ranges", HashTree::Leaf(whole)));
        }
        let subnet_tree = labeled(
            b"subnet",
            labeled(subnet, entries.into_iter().reduce(fork).unwrap()),
        );
        match sharded {
            Some(shard) => fork(
                labeled(
                    b"canister_ranges",
                    labeled(subnet, labeled(b"\x00", HashTree::Leaf(shard))),
                ),
                subnet_tree,
            ),
            None => subnet_tree,
        }
    }

    #[test]
    fn delegations_are_checked_in_both_forms_of_ranges() {
        let root = TestSigner::new(11);
        let subnet = TestSigner::new(12);
        let subnet_key = subnet.key().to_der();
        let inside = Principal::from_bytes(&[0, 0, 0, 0, 0, 0, 0, 5, 1, 1]).unwrap();
        let first = Principal::from_bytes(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 1]).unwrap();
        let last = Principal::from_bytes(&[0, 0, 0, 0, 0, 0, 0, 9, 1, 1]).unwrap();
        let outside = Principal::from_bytes(&[0, 0, 0, 0, 0, 0, 0, 10, 1, 1]).unwrap();
        let listed = ranges(&[(&first, &last)]);
        let tree = labeled(b"time", HashTree::Leaf(b"\x01"));
        for (sharded, whole) in [
            (Some(listed.as_slice()), None),
            (None, Some(listed.as_slice())),
        ] {
            let delegation =
                certificate(&root_tree(b"s", &subnet_key, sharded, whole), &root, None);
            let signed = certificate(&tree, &subnet, Some((b"s", delegation)));
            let decoded = Certificate::decode(&signed).unwrap();
            for canister in [&inside, &first, &last] {
                assert!(decoded.verify(&root.root(), canister).is_ok(), "{canister}");
            }
            assert_eq!(
                decoded.verify(&root.root(), &outside).err(),
                Some(Rejection::OutsideSubnet),
                "outside"
            );
        }
    }

    #[test]
    fn delegations_must_name_the_subnet_s_key_and_be_signed_by_the_root() {
        let root = TestSigner::new(11);
        let subnet = TestSigner::new(12);
        let subnet_key = subnet.key().to_der();
        let canister = Principal::from_bytes(&[5]).unwrap();
        let listed = ranges(&[(&canister, &canister)]);
        let tree = labeled(b"time", HashTree::Leaf(b"\x01"));
        let good = root_tree(b"s", &subnet_key, Some(&listed), None);

        let other_subnet = certificate(
            &tree,
            &subnet,
            Some((b"t", certificate(&good, &root, None))),
        );
        assert_eq!(
            Certificate::decode(&other_subnet)
                .unwrap()
                .verify(&root.root(), &canister)
                .err(),
            Some(Rejection::NoSubnetKey),
            "the delegation is to another subnet"
        );
        let by_another_root = certificate(
            &tree,
            &subnet,
            Some((b"s", certificate(&good, &TestSigner::new(13), None))),
        );
        assert_eq!(
            Certificate::decode(&by_another_root)
                .unwrap()
                .verify(&root.root(), &canister)
                .err(),
            Some(Rejection::Forged),
            "the delegation's signer is not the root"
        );
        let by_another_subnet = certificate(
            &tree,
            &TestSigner::new(14),
            Some((b"s", certificate(&good, &root, None))),
        );
        assert_eq!(
            Certificate::decode(&by_another_subnet)
                .unwrap()
                .verify(&root.root(), &canister)
                .err(),
            Some(Rejection::Forged),
            "the certificate's signer is not the subnet"
        );
        let bad_key = root_tree(b"s", b"not a key", Some(&listed), None);
        let with_bad_key = certificate(
            &tree,
            &subnet,
            Some((b"s", certificate(&bad_key, &root, None))),
        );
        assert_eq!(
            Certificate::decode(&with_bad_key)
                .unwrap()
                .verify(&root.root(), &canister)
                .err(),
            Some(Rejection::Malformed),
            "the subnet's key is not a key"
        );
        let direct = certificate(&tree, &root, None);
        assert!(
            matches!(
                Certificate::decode(&direct)
                    .unwrap()
                    .verify(&root.root(), &canister),
                Ok(Signer::Root)
            ),
            "the root subnet needs no delegation"
        );
    }

    #[test]
    fn delegations_do_not_nest() {
        let root = TestSigner::new(11);
        let tree = labeled(b"time", HashTree::Leaf(b"\x01"));
        let inner = certificate(&tree, &root, Some((b"s", certificate(&tree, &root, None))));
        let outer = certificate(&tree, &root, Some((b"s", inner)));
        assert_eq!(
            Certificate::decode(&outer).err(),
            Some(Rejection::NestedDelegation),
            "nested"
        );
    }

    #[test]
    fn badly_formed_trees_are_not_signed_for() {
        let root = TestSigner::new(11);
        let tree = fork(
            labeled(b"b", HashTree::Empty),
            labeled(b"a", HashTree::Empty),
        );
        let signed = certificate(&tree, &root, None);
        assert_eq!(
            Certificate::decode(&signed)
                .unwrap()
                .verify(&root.root(), &Principal::from_bytes(&[1]).unwrap())
                .err(),
            Some(Rejection::BadlyFormedTree),
            "unordered labels"
        );
    }

    #[test]
    fn malformed_ranges_are_refused() {
        let root = TestSigner::new(11);
        let subnet = TestSigner::new(12);
        let subnet_key = subnet.key().to_der();
        let canister = Principal::from_bytes(&[5]).unwrap();
        let tree = labeled(b"time", HashTree::Leaf(b"\x01"));
        let one = bytes(canister.as_bytes());
        for listed in [
            described(&array(&[array(std::slice::from_ref(&one))])),
            described(&array(&[array(&[one.clone(), one.clone(), one.clone()])])),
            described(&bytes(b"")),
            vec![0xff],
        ] {
            let delegation = certificate(
                &root_tree(b"s", &subnet_key, Some(&listed), None),
                &root,
                None,
            );
            let signed = certificate(&tree, &subnet, Some((b"s", delegation)));
            assert_eq!(
                Certificate::decode(&signed)
                    .unwrap()
                    .verify(&root.root(), &canister)
                    .err(),
                Some(Rejection::Malformed),
                "{listed:02x?}"
            );
        }
    }

    #[test]
    fn malformed_certificates_are_refused() {
        for input in [
            map(&[]),
            map(&[("tree", array(&[crate::ic::cbor::tests::uint(0)]))]),
            map(&[
                ("tree", array(&[crate::ic::cbor::tests::uint(0)])),
                ("signature", bytes(b"")),
                ("delegation", bytes(b"")),
            ]),
        ] {
            assert_eq!(
                Certificate::decode(&input).err(),
                Some(Rejection::Malformed),
                "{input:02x?}"
            );
        }
    }
}
