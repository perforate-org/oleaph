//! What the chain knows: which sets of files there are, which pieces are in
//! one, who keeps it, and how long it is paid for.

use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hyper::Request;
use hyper::body::Bytes;
use hyper::header::CONTENT_TYPE;
use oleaph_fetch::Fetcher;
use serde_json::{Value as Json, json};

use crate::abi::{Answer, Value, Word, encode};
use crate::piece::PieceCid;
use crate::signing::{Address, Domain, Entry, from_hex, hex, keccak};

/// How many of a list are asked for at once: what a node answers in time.
const PAGE: u64 = 100;

/// How many seconds after one block the next one comes.
const EPOCH: u64 = 30;

/// The network whose chain is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Network {
    /// Filecoin.
    Mainnet,
    /// The test network Calibration, whose money is worth nothing.
    Calibration,
}

impl Network {
    /// The network called `name`, as an address has it.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [Self::Mainnet, Self::Calibration]
            .into_iter()
            .find(|network| network.name() == name)
    }

    /// What it is called in an address.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mainnet => "mainnet",
            Self::Calibration => "calibration",
        }
    }

    /// The number that signatures for it name.
    const fn number(self) -> u64 {
        match self {
            Self::Mainnet => 314,
            Self::Calibration => 314_159,
        }
    }

    /// When its chain began, in seconds of the clock of Unix.
    const fn genesis(self) -> u64 {
        match self {
            Self::Mainnet => 1_598_306_400,
            Self::Calibration => 1_667_326_380,
        }
    }

    /// When the block numbered `epoch` comes.
    pub(crate) fn time(self, epoch: u64) -> Option<SystemTime> {
        let since = epoch.checked_mul(EPOCH)?.checked_add(self.genesis())?;
        UNIX_EPOCH.checked_add(Duration::from_secs(since))
    }

    /// The contract `FilecoinWarmStorageService`, which tells the others.
    const fn service(self) -> Address {
        Address::new(match self {
            Self::Mainnet => [
                0x84, 0x08, 0x50, 0x20, 0x33, 0xc4, 0x18, 0xe1, 0xbb, 0xc9, 0x7c, 0xe9, 0xac, 0x48,
                0xe5, 0x52, 0x8f, 0x37, 0x1a, 0x9f,
            ],
            Self::Calibration => [
                0x02, 0x92, 0x56, 0x30, 0xdf, 0x55, 0x7f, 0x95, 0x7f, 0x70, 0xe1, 0x12, 0xba, 0x06,
                0xe5, 0x09, 0x65, 0x41, 0x7c, 0xa0,
            ],
        })
    }

    /// The node that is asked unless another is told.
    #[must_use]
    pub const fn node(self) -> &'static str {
        match self {
            Self::Mainnet => "https://api.node.glif.io/rpc/v1",
            Self::Calibration => "https://api.calibration.node.glif.io/rpc/v1",
        }
    }

    /// Where signatures for the service count.
    pub(crate) const fn domain(self) -> Domain {
        Domain {
            chain: self.number(),
            contract: self.service(),
        }
    }
}

/// The contracts that the service works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Contracts {
    /// Tells what the service knows.
    view: Address,
    /// Keeps the sets of pieces, and checks their proofs.
    verifier: Address,
    /// Knows the providers.
    registry: Address,
}

/// A set of pieces that a provider keeps for one who pays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Set {
    /// Its number on the chain.
    pub id: u64,
    /// The number that its payer gave it, which signatures name.
    pub number: Word,
}

/// A provider of storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// Who is paid.
    pub payee: Address,
    /// Where it serves its pieces.
    pub url: String,
}

/// A chain, as a node of it tells.
#[derive(Debug)]
pub(crate) struct Chain {
    fetcher: Arc<Fetcher>,
    /// Where the node is asked.
    node: String,
    service: Address,
    contracts: Contracts,
}

impl Chain {
    /// The chain of `network`, which the node at `node` is asked about.
    pub(crate) fn open(fetcher: Arc<Fetcher>, network: Network, node: String) -> io::Result<Self> {
        let service = network.service();
        let mut chain = Self {
            fetcher,
            node,
            service,
            contracts: Contracts {
                view: service,
                verifier: service,
                registry: service,
            },
        };
        chain.contracts = Contracts {
            view: chain.told("viewContractAddress()")?,
            verifier: chain.told("pdpVerifierAddress()")?,
            registry: chain.told("serviceProviderRegistry()")?,
        };
        Ok(chain)
    }

    /// The address that the service tells when asked for `name`.
    fn told(&self, name: &str) -> io::Result<Address> {
        let answer = self.call(self.service, name, &[])?;
        let address = Answer::new(&answer).word(0).as_ref().and_then(Address::of);
        address.ok_or_else(|| odd(name))
    }

    /// The number of the block until which `payer` can pay for all that is kept
    /// for them, if it ends.
    pub(crate) fn paid(&self, payer: Address) -> io::Result<Option<u64>> {
        let name = "getAccountInfoIfSettled(address,address)";
        let token = self.told("usdfcTokenAddress()")?;
        let args = [token, payer].map(|address| Value::Word(address.word()));
        let answer = self.call(self.told("paymentsContractAddress()")?, name, &args)?;
        let until = Answer::new(&answer).number(0).ok_or_else(|| odd(name))?;
        // Who pays for nothing can do so for ever.
        Ok(u64::try_from(until).ok())
    }

    /// The provider numbered `id`, also when it takes no more files.
    pub(crate) fn provider(&self, id: u64) -> io::Result<Listed> {
        let name = "getProviderWithProduct(uint256,uint8)";
        // The first product is the one with proofs of possession.
        let args = [Value::number(id), Value::number(0_u8)];
        let answer = self.call(self.contracts.registry, name, &args)?;
        provided(Answer::new(&answer)).ok_or_else(|| odd(name))
    }

    /// The set that `provider` keeps for `payer`, not ended, of which `about`
    /// is known.
    pub(crate) fn set(
        &self,
        payer: Address,
        provider: u64,
        about: Entry<'_>,
    ) -> io::Result<Option<Set>> {
        let name = "getClientDataSets(address,uint256,uint256)";
        let mut from = 0_u64;
        loop {
            let args = [
                Value::Word(payer.word()),
                Value::number(from),
                Value::number(PAGE),
            ];
            let answer = self.call(self.contracts.view, name, &args)?;
            let sets = kept(Answer::new(&answer)).ok_or_else(|| odd(name))?;
            let last = u64::try_from(sets.len()).is_ok_and(|len| len < PAGE);
            let sets = sets.iter().filter_map(|kept| kept.with(provider));
            let mut meant = sets.map(|set| {
                let known = self.about(set.id, about.0)?;
                let is_meant = known.as_deref() == Some(about.1.as_bytes());
                Ok(is_meant.then_some(set))
            });
            let found = meant.find_map(io::Result::transpose).transpose()?;
            if found.is_some() || last {
                return Ok(found);
            }
            from = from.saturating_add(PAGE);
        }
    }

    /// What is known of the set `id` under `key`.
    fn about(&self, id: u64, key: &str) -> io::Result<Option<Vec<u8>>> {
        let name = "getDataSetMetadata(uint256,string)";
        let args = [Value::number(id), Value::text(key)];
        let answer = self.call(self.contracts.view, name, &args)?;
        let answer = Answer::new(&answer);
        let known = answer.id(0).ok_or_else(|| odd(name))?;
        let value = answer.bytes(1).ok_or_else(|| odd(name))?;
        Ok((known != 0).then(|| value.to_vec()))
    }

    /// The pieces in the set `id`, by their numbers, in order, but those that
    /// are about to be removed.
    pub(crate) fn pieces(&self, id: u64) -> io::Result<Vec<(u64, PieceCid)>> {
        let name = "getActivePiecesByCursor(uint256,uint256,uint256)";
        let mut pieces: Vec<(u64, PieceCid)> = Vec::new();
        let mut from = 0_u64;
        loop {
            let args = [id, from, PAGE].map(Value::number);
            let answer = self.call(self.contracts.verifier, name, &args)?;
            let (page, rest) = listed(Answer::new(&answer)).ok_or_else(|| odd(name))?;
            let last = page.last().map(|(number, _)| *number);
            pieces.extend(page);
            match (rest, last) {
                (Rest::More, Some(last)) => from = last.saturating_add(1),
                (Rest::More | Rest::None, _) => break,
            }
        }
        let leaving = self.leaving(id)?;
        pieces.retain(|(number, _)| !leaving.contains(number));
        Ok(pieces)
    }

    /// The numbers of the pieces that are about to be removed from the set
    /// `id`.
    fn leaving(&self, id: u64) -> io::Result<Vec<u64>> {
        let name = "getScheduledRemovals(uint256)";
        let answer = self.call(self.contracts.verifier, name, &[Value::number(id)])?;
        let leaving = Answer::new(&answer).list(0, Answer::id);
        leaving.ok_or_else(|| odd(name))
    }

    /// Whether `piece` is in the set `id`.
    pub(crate) fn has(&self, id: u64, piece: &PieceCid) -> io::Result<bool> {
        let name = "findPieceIdsByCid(uint256,(bytes),uint256,uint256)";
        let args = [
            Value::number(id),
            Value::Tuple(vec![Value::Bytes(piece.to_bytes())]),
            Value::number(0_u8),
            Value::number(1_u8),
        ];
        let answer = self.call(self.contracts.verifier, name, &args)?;
        let found = Answer::new(&answer).list(0, Answer::id);
        Ok(!found.ok_or_else(|| odd(name))?.is_empty())
    }

    /// What the function `name` of `contract` answers `args`.
    fn call(&self, contract: Address, name: &str, args: &[Value]) -> io::Result<Vec<u8>> {
        let selector = keccak(&[name.as_bytes()]);
        let data = [selector.get(..4).unwrap_or_default(), &encode(args)].concat();
        let asked = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "eth_call",
            "params": [{ "to": contract.to_string(), "data": hex(&data) }, "latest"],
        });
        let body = Bytes::from(asked.to_string());
        let answer = self.fetcher.ask(|| {
            Request::post(&self.node)
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone())
                .map_err(io::Error::other)
        });
        let failed = |why: String| io::Error::other(format!("{} on {name}: {why}", self.node));
        let answer = answer.map_err(|error| failed(error.to_string()))?;
        if !answer.status().is_success() {
            return Err(failed(answer.status().to_string()));
        }
        let answer: Json =
            serde_json::from_slice(answer.body()).map_err(|error| failed(error.to_string()))?;
        if let Some(error) = answer.get("error").filter(|error| !error.is_null()) {
            return Err(failed(error.to_string()));
        }
        let result = answer.get("result").and_then(Json::as_str);
        let bytes = result.and_then(|text| from_hex(text.strip_prefix("0x")?));
        bytes.ok_or_else(|| failed("no answer".to_owned()))
    }
}

/// A set as the service tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
    set: Set,
    provider: u64,
    /// When it ends, or ended, if it was ended.
    ends: Option<u64>,
}

impl Kept {
    /// The set, if `provider` keeps it and goes on to.
    fn with(&self, provider: u64) -> Option<Set> {
        (self.provider == provider && self.ends.is_none()).then_some(self.set)
    }
}

/// The sets that `answer` tells: 13 words each, `DataSetInfoView`.
fn kept(answer: Answer<'_>) -> Option<Vec<Kept>> {
    answer.list(0, |sets, at| {
        let first = at.checked_mul(13)?;
        let field = |field: usize| first.checked_add(field);
        Some(Kept {
            set: Set {
                id: sets.id(field(12)?)?,
                number: sets.word(field(7)?)?,
            },
            ends: Some(sets.id(field(8)?)?).filter(|end| *end != 0),
            provider: sets.id(field(9)?)?,
        })
    })
}

/// Whether there is more behind a part of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    More,
    None,
}

/// The pieces that `answer` tells, and whether there are more.
fn listed(answer: Answer<'_>) -> Option<(Vec<(u64, PieceCid)>, Rest)> {
    let cid = |pieces: Answer<'_>, at| PieceCid::from_bytes(pieces.tuple(at)?.bytes(0)?).ok();
    let pieces = answer.list(0, cid)?;
    let numbers = answer.list(1, Answer::id)?;
    let rest = match answer.id(2)? {
        0 => Rest::None,
        _ => Rest::More,
    };
    (pieces.len() == numbers.len()).then(|| (numbers.into_iter().zip(pieces).collect(), rest))
}

/// The provider that `answer` tells, `ProviderWithProduct`.
fn provided(answer: Answer<'_>) -> Option<Listed> {
    let whole = answer.tuple(0)?;
    let (info, product) = (whole.tuple(1)?, whole.tuple(2)?);
    let payee = Address::of(&info.word(1)?)?;
    let bytes = |list: Answer<'_>, at| Some(list.bytes(at)?.to_vec());
    let keys = product.list(1, bytes)?;
    let mut known = keys.into_iter().zip(whole.list(3, bytes)?);
    let (_, url) = known.find(|(name, _)| name == b"serviceURL")?;
    let url = String::from_utf8(url).ok()?;
    let url = url.trim_end_matches('/').to_owned();
    Some(Listed { payee, url })
}

/// The error for a contract whose function `name` answered something else than
/// it should.
fn odd(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the contract's answer to {name} is not as it should be"),
    )
}

#[cfg(test)]
mod tests {
    use super::{Kept, Listed, Network, Rest, Set, kept, listed, provided};
    use crate::PieceCid;
    use crate::abi::{Answer, word};
    use crate::signing::from_hex;

    /// Who is paid in the answers below.
    const PAYEE: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";

    fn written(lines: &[&str]) -> Vec<u8> {
        from_hex(&lines.concat()).unwrap()
    }

    #[test]
    fn a_network_goes_by_its_name() {
        for network in [Network::Mainnet, Network::Calibration] {
            assert_eq!(Network::named(network.name()), Some(network));
        }
        assert_eq!(Network::named("Mainnet"), None);
    }

    /// As `@filoz/synapse-core` 0.13.5 has them.
    #[test]
    fn the_service_is_where_others_have_it() {
        for (network, address) in [
            (
                Network::Mainnet,
                "0x8408502033c418e1bbc97ce9ac48e5528f371a9f",
            ),
            (
                Network::Calibration,
                "0x02925630df557f957f70e112ba06e50965417ca0",
            ),
        ] {
            assert_eq!(network.service().to_string(), address);
        }
    }

    #[test]
    fn a_network_has_its_own_number_and_node() {
        let (mainnet, calibration) = (Network::Mainnet, Network::Calibration);
        assert_eq!((mainnet.number(), calibration.number()), (314, 314_159));
        assert_eq!(mainnet.node(), "https://api.node.glif.io/rpc/v1");
        let node = "https://api.calibration.node.glif.io/rpc/v1";
        assert_eq!(calibration.node(), node);
    }

    // The answers below were written by `viem` with the interfaces that
    // `@filoz/synapse-core` 0.13.5 has of the contracts.

    #[test]
    fn pieces_are_read_from_an_answer() {
        let answer = written(&[
            "0000000000000000000000000000000000000000000000000000000000000060",
            "00000000000000000000000000000000000000000000000000000000000001c0",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "00000000000000000000000000000000000000000000000000000000000000c0",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000027",
            "01559120227c02662f870661e1ebba68353593ef69ec90d318cf9798dc5fe100",
            "fba9f4d497071900000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000027",
            "015591202278027c26ed48f69b303a8c96e988c9d502a56b5f11847c82411c80",
            "6c5fc6fea5341600000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000003",
            "0000000000000000000000000000000000000000000000000000000000000009",
        ]);
        let named = |text: &str| PieceCid::of(text.as_bytes()).unwrap();
        let pieces = vec![(3, named("one")), (9, named("another"))];
        assert_eq!(listed(Answer::new(&answer)), Some((pieces, Rest::More)));
        assert_eq!(listed(Answer::new(&answer[..64])), None);

        let mut end = answer;
        end[95] = 0;
        let (_, rest) = listed(Answer::new(&end)).unwrap();
        assert_eq!(rest, Rest::None);
    }

    #[test]
    fn sets_are_read_from_an_answer() {
        let answer = written(&[
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000002e988a386a799f506693793c6a5af6b54dfaabfb",
            "00000000000000000000000070997970c51812dc3a010c7d01b50e0d17dc79c8",
            "00000000000000000000000070997970c51812dc3a010c7d01b50e0d17dc79c8",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000123400000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000004",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "0000000000000000000000000000000000000000000000000000000000000006",
            "0000000000000000000000000000000000000000000000000000000000000007",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000002e988a386a799f506693793c6a5af6b54dfaabfb",
            "00000000000000000000000070997970c51812dc3a010c7d01b50e0d17dc79c8",
            "00000000000000000000000070997970c51812dc3a010c7d01b50e0d17dc79c8",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000123400000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000063",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "0000000000000000000000000000000000000000000000000000000000000006",
            "0000000000000000000000000000000000000000000000000000000000000008",
        ]);
        let mut number = [0; 32];
        number[5..7].copy_from_slice(&[0x12, 0x34]);
        let of = |id, provider, ends| Kept {
            set: Set { id, number },
            provider,
            ends,
        };
        let sets = [of(7, 4, None), of(8, 5, Some(99))];
        assert_eq!(kept(Answer::new(&answer)).as_deref(), Some(&sets[..]));
        assert_eq!(sets[0].with(4), Some(Set { id: 7, number }));
        assert_eq!(sets[0].with(5), None, "another's");
        assert_eq!(sets[1].with(5), None, "it ends");
        assert_ne!(number, word(0x1234_u16));
    }

    #[test]
    fn a_provider_is_read_from_an_answer() {
        let answer = written(&[
            "0000000000000000000000000000000000000000000000000000000000000020",
            "0000000000000000000000000000000000000000000000000000000000000004",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0000000000000000000000000000000000000000000000000000000000000180",
            "00000000000000000000000000000000000000000000000000000000000002c0",
            "0000000000000000000000002e988a386a799f506693793c6a5af6b54dfaabfb",
            "00000000000000000000000070997970c51812dc3a010c7d01b50e0d17dc79c8",
            "00000000000000000000000000000000000000000000000000000000000000a0",
            "00000000000000000000000000000000000000000000000000000000000000e0",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000007",
            "536f6d656f6e6500000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000060",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0000000000000000000000000000000000000000000000000000000000000008",
            "6c6f636174696f6e000000000000000000000000000000000000000000000000",
            "000000000000000000000000000000000000000000000000000000000000000a",
            "7365727669636555524c00000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0000000000000000000000000000000000000000000000000000000000000004",
            "433d555300000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000018",
            "68747470733a2f2f7064702e6578616d706c652e636f6d2f0000000000000000",
        ]);
        let expected = Listed {
            payee: PAYEE.parse().unwrap(),
            url: "https://pdp.example.com".to_owned(),
        };
        assert_eq!(provided(Answer::new(&answer)), Some(expected));
    }
}
