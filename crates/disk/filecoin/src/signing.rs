//! What the owner of files signs, for a provider to have the chain do it: typed
//! data (EIP-712), as the contract `FilecoinWarmStorageService` checks it.

use std::fmt;
use std::str::FromStr;

use k256::ecdsa::SigningKey;
use sha3::{Digest as _, Keccak256};

use crate::PieceCid;
use crate::abi::{Value, Word, encode, word};

/// How many bytes an address has.
const ADDRESS: usize = 20;

/// Who has an account on the chain, or a contract.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address([u8; ADDRESS]);

/// Why a text is no address, or no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Illegible {
    /// It is not an address: `0x` and 40 hex digits.
    #[error("no address: 0x and 40 hex digits")]
    Address,
    /// It is not a key: 64 hex digits, which may follow `0x`.
    #[error("no key: 64 hex digits, which may follow 0x")]
    Key,
}

impl Address {
    /// The one that `bytes` are.
    pub(crate) const fn new(bytes: [u8; ADDRESS]) -> Self {
        Self(bytes)
    }

    /// The one in the last bytes of `word`.
    pub(crate) fn of(word: &Word) -> Option<Self> {
        word.last_chunk().copied().map(Self)
    }

    /// It as contracts are asked with it.
    pub(crate) const fn word(self) -> Word {
        let mut word = [0; 32];
        if let Some(low) = word.last_chunk_mut() {
            *low = self.0;
        }
        word
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({self})")
    }
}

impl FromStr for Address {
    type Err = Illegible;

    fn from_str(text: &str) -> Result<Self, Illegible> {
        let digits = text.strip_prefix("0x").ok_or(Illegible::Address)?;
        let bytes = from_hex(digits).and_then(|bytes| bytes.try_into().ok());
        bytes.map(Self).ok_or(Illegible::Address)
    }
}

/// A key that signs for the owner of files: their own, or one that the chain
/// knows may do some of what they may.
#[derive(Clone)]
pub struct Signer(SigningKey);

impl Signer {
    /// The account that the chain knows the key as.
    #[must_use]
    pub fn address(&self) -> Address {
        let point = self.0.verifying_key().to_sec1_point(false);
        // The first byte says how the point is written.
        let hash = keccak(&[point.as_bytes().get(1..).unwrap_or_default()]);
        Address(*hash.last_chunk().unwrap_or(&[0; ADDRESS]))
    }

    /// Its signature of `digest`, as contracts take it.
    fn sign(&self, digest: &Word) -> Vec<u8> {
        let (signature, recovery) = self.0.sign_prehash_recoverable(digest);
        let version = recovery.to_byte().saturating_add(27);
        [&signature.to_bytes()[..], &[version]].concat()
    }
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signer({}, ..)", self.address())
    }
}

impl FromStr for Signer {
    type Err = Illegible;

    fn from_str(text: &str) -> Result<Self, Illegible> {
        let digits = text.trim();
        let bytes = from_hex(digits.strip_prefix("0x").unwrap_or(digits));
        let key = bytes.and_then(|bytes| SigningKey::from_slice(&bytes).ok());
        key.map(Self).ok_or(Illegible::Key)
    }
}

/// Where signatures count: at one contract of one chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Domain {
    pub chain: u64,
    pub contract: Address,
}

/// A name and what it is, which the chain keeps with a set of files.
pub(crate) type Entry<'a> = (&'a str, &'a str);

const ENTRY: &str = "MetadataEntry(string key,string value)";
const CREATE: &str =
    "CreateDataSet(uint256 clientDataSetId,address payee,MetadataEntry[] metadata)";
const ADD: &str = "AddPieces(uint256 clientDataSetId,uint256 nonce,Cid[] pieceData,PieceMetadata[] pieceMetadata)";
const CID: &str = "Cid(bytes data)";
const PIECE: &str = "PieceMetadata(uint256 pieceIndex,MetadataEntry[] metadata)";
const REMOVE: &str = "SchedulePieceRemovals(uint256 clientDataSetId,uint256[] pieceIds)";

impl Domain {
    /// What `signer` hands a provider that is paid as `to`, for it to make a
    /// set of files that `payer` pays for, under the number `set`, of which
    /// `about` is known.
    pub(crate) fn create(
        self,
        signer: &Signer,
        (payer, to): (Address, Address),
        set: Word,
        about: &[Entry<'_>],
    ) -> Vec<u8> {
        let kind = keccak(&[CREATE.as_bytes(), ENTRY.as_bytes()]);
        let known = keccak(&[&about.iter().flat_map(entry).collect::<Vec<u8>>()]);
        let signature = self.sign(signer, &[kind, set, to.word(), known]);
        encode(&[
            Value::Word(payer.word()),
            Value::Word(set),
            Value::list(about, |(key, _)| Value::text(key)),
            Value::list(about, |(_, value)| Value::text(value)),
            Value::Bytes(signature),
        ])
    }

    /// What `signer` hands the provider, for it to add `pieces` to the set `set`.
    /// It counts once for each `nonce`.
    pub(crate) fn add(
        self,
        signer: &Signer,
        set: Word,
        nonce: Word,
        pieces: &[PieceCid],
    ) -> Vec<u8> {
        let kinds = [ADD, CID, ENTRY, PIECE].map(str::as_bytes);
        let of =
            |piece: &PieceCid| keccak(&[&keccak(&[CID.as_bytes()]), &keccak(&[&piece.to_bytes()])]);
        let pieces: Vec<Word> = pieces.iter().map(of).collect();
        // Nothing more is known of any, which no list says.
        let (pieces, known) = (keccak(&[&pieces.concat()]), keccak(&[]));
        let signature = self.sign(signer, &[keccak(&kinds), set, nonce, pieces, known]);
        encode(&[
            Value::Word(nonce),
            Value::List(Vec::new()),
            Value::List(Vec::new()),
            Value::Bytes(signature),
        ])
    }

    /// What `signer` hands the provider, for it to remove the pieces numbered
    /// `pieces` from the set `set`.
    pub(crate) fn remove(self, signer: &Signer, set: Word, pieces: &[u64]) -> Vec<u8> {
        let numbers: Vec<u8> = pieces.iter().flat_map(|piece| word(*piece)).collect();
        let fields = [keccak(&[REMOVE.as_bytes()]), set, keccak(&[&numbers])];
        encode(&[Value::Bytes(self.sign(signer, &fields))])
    }

    /// The signature of the structure with `fields`, the first of which is the
    /// hash of its type.
    fn sign(self, signer: &Signer, fields: &[Word]) -> Vec<u8> {
        let kind =
            "EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)";
        let domain = keccak(&[
            &keccak(&[kind.as_bytes()]),
            &keccak(&[b"FilecoinWarmStorageService"]),
            &keccak(&[b"1"]),
            &word(self.chain),
            &self.contract.word(),
        ]);
        signer.sign(&keccak(&[
            b"\x19\x01",
            &domain,
            &keccak(&[&fields.concat()]),
        ]))
    }
}

/// The hash of an entry.
fn entry((key, value): &Entry<'_>) -> Word {
    keccak(&[
        &keccak(&[ENTRY.as_bytes()]),
        &keccak(&[key.as_bytes()]),
        &keccak(&[value.as_bytes()]),
    ])
}

/// The hash of `parts`, one after the other.
pub(crate) fn keccak(parts: &[&[u8]]) -> Word {
    let hash = parts.iter().fold(Keccak256::new(), Keccak256::chain_update);
    hash.finalize().into()
}

/// `bytes` in hex, after `0x`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold("0x".to_owned(), |mut text, byte| {
        // Writing to a text cannot fail.
        let _written = write!(text, "{byte:02x}");
        text
    })
}

/// The bytes that `digits`, two for each, are.
pub(crate) fn from_hex(digits: &str) -> Option<Vec<u8>> {
    let digit = |digit: &u8| char::from(*digit).to_digit(16);
    let byte = |pair: &[u8]| match pair {
        [high, low] => u8::try_from(digit(high)?.checked_mul(16)?.checked_add(digit(low)?)?).ok(),
        _ => None,
    };
    digits.as_bytes().chunks(2).map(byte).collect()
}

#[cfg(test)]
mod tests {
    use super::{Address, Domain, Illegible, Signer, hex, keccak};
    use crate::PieceCid;
    use crate::abi::word;

    /// The key that the tests of the contracts sign with.
    const KEY: &str = "0x1234567890123456789012345678901234567890123456789012345678901234";
    /// The account that it is.
    const PAYER: &str = "0x2e988a386a799f506693793c6a5af6b54dfaabfb";
    /// The number of the set of files, as they have it.
    const SET: u16 = 12345;

    fn signer() -> Signer {
        KEY.parse().unwrap()
    }

    /// The test network, as the contracts' own tests have it.
    fn domain() -> Domain {
        Domain {
            chain: 314_159,
            contract: "0x02925630df557F957f70E112bA06e50965417CA0"
                .parse()
                .unwrap(),
        }
    }

    /// `lines`, as one.
    fn written(lines: &[&str]) -> String {
        format!("0x{}", lines.concat())
    }

    #[test]
    fn a_hash_is_the_one_that_ethereum_takes() {
        let empty = "0xc5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470";
        assert_eq!(hex(&keccak(&[])), empty);
        assert_eq!(keccak(&[b"a", b"b"]), keccak(&[b"ab"]));
    }

    #[test]
    fn a_key_has_an_address_and_is_not_shown() {
        let signer = signer();
        assert_eq!(signer.address().to_string(), PAYER);
        assert_eq!(format!("{signer:?}"), format!("Signer({PAYER}, ..)"));
        let address: Address = PAYER.parse().unwrap();
        assert_eq!(address, signer.address());
        assert_eq!(format!("{address:?}"), format!("Address({PAYER})"));
        assert_eq!(Address::of(&address.word()), Some(address));
        let bare: Signer = format!("{}\n", KEY.trim_start_matches("0x"))
            .parse()
            .unwrap();
        assert_eq!(bare.address(), address);
    }

    #[test]
    fn what_is_no_address_or_key_is_refused() {
        for text in [
            "",
            "0x",
            PAYER.trim_start_matches("0x"),
            PAYER.get(..41).unwrap(),
            "0x+e988a386a799f506693793c6a5af6b54dfaabfb",
        ] {
            assert_eq!(text.parse::<Address>(), Err(Illegible::Address), "{text}");
        }
        let none = "0".repeat(64);
        for text in ["", "0x", KEY.get(..65).unwrap(), &none] {
            assert_eq!(text.parse::<Signer>().err(), Some(Illegible::Key), "{text}");
        }
    }

    // What each test below expects was written by `@filoz/synapse-core`
    // 0.13.5. The signatures of the first and the last are those that the
    // contracts are tested with, too.

    #[test]
    fn a_set_is_asked_for_as_the_contract_checks_it() {
        let payee = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let parties = (signer().address(), payee.parse().unwrap());
        let about = [("title", "TestDataSet")];
        let asked = domain().create(&signer(), parties, word(SET), &about);
        let expected = written(&[
            "0000000000000000000000002e988a386a799f506693793c6a5af6b54dfaabfb",
            "0000000000000000000000000000000000000000000000000000000000003039",
            "00000000000000000000000000000000000000000000000000000000000000a0",
            "0000000000000000000000000000000000000000000000000000000000000120",
            "00000000000000000000000000000000000000000000000000000000000001a0",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "7469746c65000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "000000000000000000000000000000000000000000000000000000000000000b",
            "5465737444617461536574000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000041",
            "71b76dc59fda32a090b48744f047748725f1989d69c24b25713ff7c175f36525",
            "5d96f112712439fc01a2a9c6fb6cd5e0e78bd57888677cb5172f08acebfc34e2",
            "1b00000000000000000000000000000000000000000000000000000000000000",
        ]);
        assert_eq!(hex(&asked), expected);
    }

    #[test]
    fn pieces_are_added_as_the_contract_checks_it() {
        let pieces = [&b"one"[..], b"another"].map(|bytes| PieceCid::of(bytes).unwrap());
        let asked = domain().add(&signer(), word(SET), word(1_u8), &pieces);
        let expected = written(&[
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "00000000000000000000000000000000000000000000000000000000000000a0",
            "00000000000000000000000000000000000000000000000000000000000000c0",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000041",
            "d74d0a4a47a78247bd2dd9c03c0562967730f6e730ae199e5653e289245f5411",
            "46bf8284db92f22a974b40f00550023e47e0691ed6e04f2f0243d9c0aab20998",
            "1b00000000000000000000000000000000000000000000000000000000000000",
        ]);
        assert_eq!(hex(&asked), expected);
    }

    #[test]
    fn pieces_are_removed_as_the_contract_checks_it() {
        let asked = domain().remove(&signer(), word(SET), &[1, 3, 5]);
        let expected = written(&[
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000041",
            "16df3928604421914122d3ad071558e6e704b9d28bd38bdf93b02ca876049735",
            "1981d111edc0d7a470213e8cf235a72c2ae4dd8dc426a144b2b9fdd4a4035f09",
            "1c00000000000000000000000000000000000000000000000000000000000000",
        ]);
        assert_eq!(hex(&asked), expected);
    }
}
