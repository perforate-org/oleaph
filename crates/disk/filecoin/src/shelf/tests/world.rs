//! A provider and a chain that are made up: one server for both, which checks
//! what it is asked as they do.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use parking_lot::Mutex;
use serde_json::{Value as Json, json};

use crate::abi::{Answer, Value, Word, encode, word};
use crate::chain::Network;
use crate::signing::{Address, Signer, from_hex, hex, keccak};
use crate::{Filecoin, PieceCid};

const PAYER: Address = Address::new([0x99; 20]);
const PAYEE: Address = Address::new([0x44; 20]);
const VIEW: Address = Address::new([0x11; 20]);
const VERIFIER: Address = Address::new([0x22; 20]);
const REGISTRY: Address = Address::new([0x33; 20]);
const PAYMENTS: Address = Address::new([0x55; 20]);
const TOKEN: Address = Address::new([0x66; 20]);
const KEY: &str = "0x1234567890123456789012345678901234567890123456789012345678901234";

/// The number of the set on the chain.
const SET: u64 = 7;

/// How many pieces the chain tells at once, fewer than it is asked for.
const TOLD: usize = 40;

/// What the chain does with what it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chain {
    /// It does it at once.
    Quick,
    /// It does it only when it was asked for something a few times.
    Slow,
    /// It refuses it.
    Refusing,
    /// It would refuse it, as the provider finds before it sends it.
    Reverting,
    /// It never does it.
    Stuck,
}

/// How the provider's server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Server {
    /// As it should.
    Well,
    /// As if all that is put there had been before, and its answer lost.
    Again,
    /// With whole pieces when asked for a part.
    Whole,
    /// As if it did not know of what the chain did, so many more times.
    Behind(u8),
}

/// What the chain is sent.
#[derive(Debug, Clone)]
enum Order {
    Create(Word, Vec<PieceCid>),
    Add(Vec<PieceCid>),
    Remove(Vec<u64>),
}

#[derive(Debug)]
struct State {
    address: SocketAddr,
    chain: Chain,
    server: Server,
    uploads: Vec<Vec<u8>>,
    parked: BTreeMap<String, Vec<u8>>,
    /// The numbers of the sets that ended.
    ended: Vec<Word>,
    /// The numbers that sets were to have.
    numbers: Vec<Word>,
    /// The number that the payer gave the set, once there is one.
    set: Option<Word>,
    /// All pieces that were ever in it, by their numbers.
    pieces: Vec<PieceCid>,
    leaving: Vec<u64>,
    /// What the chain was sent and has not done, and how many more questions
    /// it takes.
    orders: Vec<(Order, u8)>,
    sent: usize,
    asked: usize,
    /// Until when the payer can pay, as the chain says it.
    paid: Word,
}

/// Both of them.
pub(super) struct World(Arc<Mutex<State>>);

/// What is asked, but for its headers.
struct Asked {
    method: String,
    path: String,
    range: Option<(usize, usize)>,
    body: Vec<u8>,
}

/// A status, where the answer points to, and what it says.
type Told = (u16, Option<String>, Vec<u8>);

impl World {
    pub(super) fn new(chain: Chain) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let state = Arc::new(Mutex::new(State {
            address: listener.local_addr().unwrap(),
            chain,
            server: Server::Well,
            uploads: Vec::new(),
            parked: BTreeMap::new(),
            ended: Vec::new(),
            numbers: Vec::new(),
            set: None,
            pieces: Vec::new(),
            leaving: Vec::new(),
            orders: Vec::new(),
            sent: 0,
            asked: 0,
            paid: [0xff; 32],
        }));
        let world = Arc::clone(&state);
        let _serving = thread::spawn(move || {
            for stream in listener.incoming() {
                let world = Arc::clone(&world);
                let _answering = thread::spawn(move || answer(&world, &stream.unwrap()));
            }
        });
        Self(state)
    }

    pub(super) fn open(&self) -> Filecoin {
        self.open_as("filecoin://calibration/4/db")
    }

    pub(super) fn open_as(&self, site: &str) -> Filecoin {
        let account = format!("{PAYER} {KEY} http://{}/rpc", self.0.lock().address);
        Filecoin::open(site.parse().unwrap(), account.parse().unwrap()).unwrap()
    }

    /// The files for one who has no key.
    pub(super) fn reader(&self) -> Filecoin {
        let account = format!("{PAYER} http://{}/rpc", self.0.lock().address);
        let site = "filecoin://calibration/4/db".parse().unwrap();
        Filecoin::open(site, account.parse().unwrap()).unwrap()
    }

    /// How often the chain was sent something, each time for a fee.
    pub(super) fn sent(&self) -> usize {
        self.0.lock().sent
    }

    /// Has the payer's money end at `epoch`.
    pub(super) fn pay_until(&self, epoch: u64) {
        self.0.lock().paid = word(epoch);
    }

    /// How often the chain was asked something.
    pub(super) fn asked(&self) -> usize {
        self.0.lock().asked
    }

    /// Ends the set, and lets its pieces go.
    pub(super) fn end(&self) {
        let mut state = self.0.lock();
        let set = state.set.take().unwrap();
        state.ended.push(set);
        state.pieces.clear();
    }

    /// The numbers that sets were to have.
    pub(super) fn numbers(&self) -> Vec<Word> {
        self.0.lock().numbers.clone()
    }

    /// Has the provider's server answer like `server`.
    pub(super) fn serve(&self, server: Server) {
        self.0.lock().server = server;
    }

    /// Where the provider is.
    pub(super) fn address(&self) -> SocketAddr {
        self.0.lock().address
    }

    /// Changes the end of each piece that the provider has.
    pub(super) fn spoil(&self) {
        for bytes in self.0.lock().parked.values_mut() {
            *bytes.last_mut().unwrap() ^= 1;
        }
    }

    /// Has the provider lose all pieces.
    pub(super) fn lose(&self) {
        self.0.lock().parked.clear();
    }
}

fn answer(world: &Mutex<State>, stream: &TcpStream) {
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let _read = reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        lines.push(line.trim().to_lowercase());
    }
    let Some(first) = lines.first() else {
        return;
    };
    let header = |name: &str| lines.iter().find_map(|line| line.strip_prefix(name));
    let len = header("content-length: ").map_or(0, |len| len.parse().unwrap());
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    let kind = match (first.as_str(), len) {
        (_, 0) => None,
        (put, _) if put.starts_with("put ") => Some("application/octet-stream"),
        _ => Some("application/json"),
    };
    assert_eq!(header("content-type: "), kind);
    let mut words = first.split(' ').map(str::to_owned);
    let range = header("range: bytes=").map(|range| {
        let (start, last) = range.split_once('-').unwrap();
        (start.parse().unwrap(), last.parse().unwrap())
    });
    let asked = Asked {
        method: words.next().unwrap(),
        path: words.next().unwrap(),
        range,
        body,
    };
    let (status, there, told) = world.lock().answer(&asked);
    let there = there.map_or_else(String::new, |there| format!("location: {there}\r\n"));
    let told_len = told.len();
    let head = format!(
        "HTTP/1.1 {status} It\r\n{there}content-length: {told_len}\r\nconnection: close\r\n\r\n"
    );
    let mut stream = stream;
    stream
        .write_all(&[head.as_bytes(), &told].concat())
        .unwrap();
}

/// The number that `text` ends with.
fn number(text: &str) -> usize {
    text.rsplit('/').next().unwrap().parse().unwrap()
}

impl State {
    fn answer(&mut self, asked: &Asked) -> Told {
        let json = || serde_json::from_slice::<Json>(&asked.body).unwrap();
        let path = asked.path.as_str();
        if let Server::Behind(times) = &mut self.server
            && path.starts_with("/pdp/data-sets/7/pieces")
            && let Some(rest) = times.checked_sub(1)
        {
            *times = rest;
            return (404, None, Vec::new());
        }
        match (asked.method.as_str(), path) {
            ("post", "/rpc") => {
                self.asked = self.asked.saturating_add(1);
                self.go_on();
                let result = hex(&self.told(&json()["params"][0]));
                let answer = json!({ "jsonrpc": "2.0", "id": 1, "error": null, "result": result });
                (200, None, answer.to_string().into_bytes())
            }
            ("post", "/pdp/piece/uploads") => {
                let there = format!("{path}/{}", self.uploads.len());
                self.uploads.push(Vec::new());
                (201, Some(there), Vec::new())
            }
            ("put", _) => {
                self.uploads[number(path)].clone_from(&asked.body);
                let status = match self.server {
                    Server::Well | Server::Whole | Server::Behind(_) => 204,
                    Server::Again => 409,
                };
                (status, None, Vec::new())
            }
            ("post", _) if path.starts_with("/pdp/piece/uploads/") => {
                let bytes = self.uploads[number(path)].clone();
                let json = json();
                assert_eq!(json["read"], "public");
                let named = json["pieceCid"].as_str().unwrap().to_owned();
                assert_eq!(PieceCid::of(&bytes).unwrap().to_string(), named);
                let _before = self.parked.insert(named, bytes);
                (200, None, Vec::new())
            }
            ("post", "/pdp/data-sets/create-and-add") => self.create(&json()),
            ("post", "/pdp/data-sets/7/pieces") => {
                let json = json();
                let pieces = self.pieces(&json);
                let permit = bytes(&json["extraData"]);
                check(&permit, self.set.unwrap(), &pieces);
                self.send(Order::Add(pieces));
                (
                    201,
                    Some("/pdp/data-sets/7/pieces/added/0x2".to_owned()),
                    Vec::new(),
                )
            }
            ("delete", _) => {
                let json = json();
                let some = json["pieceIds"].as_array().unwrap();
                let some: Vec<u64> = some.iter().map(|some| some.as_u64().unwrap()).collect();
                assert_eq!(path, format!("/pdp/data-sets/7/pieces/{}", some[0]));
                let set = self.set.unwrap();
                let permit = Network::Calibration.domain().remove(&key(), set, &some);
                assert_eq!(json["extraData"], hex(&permit));
                self.send(Order::Remove(some));
                (200, None, br#"{"txHash":"0x3"}"#.to_vec())
            }
            ("get", "/pdp/data-sets/created/0x1") => self.outcome("ok"),
            ("get", "/pdp/data-sets/7/pieces/added/0x2") => self.outcome("addMessageOk"),
            ("get", _) => {
                if let Some(piece) = path.strip_prefix("/piece/") {
                    return (307, Some(format!("/public/{piece}")), Vec::new());
                }
                self.read(path.strip_prefix("/public/").unwrap(), asked.range)
            }
            other => panic!("{other:?}"),
        }
    }

    fn read(&self, piece: &str, range: Option<(usize, usize)>) -> Told {
        let range = range.filter(|_| self.server != Server::Whole);
        match (self.parked.get(piece), range) {
            (None, _) => (404, None, Vec::new()),
            (Some(bytes), None) => (200, None, bytes.clone()),
            (Some(bytes), Some((start, _))) if start >= bytes.len() => (416, None, Vec::new()),
            (Some(bytes), Some((start, last))) => {
                let end = bytes.len().min(last.saturating_add(1));
                (206, None, bytes[start..end].to_vec())
            }
        }
    }

    /// What became of what the chain was sent, which `named` says.
    fn outcome(&self, named: &str) -> Told {
        let answer = match self.chain {
            Chain::Refusing => json!({ named: false }),
            Chain::Stuck => json!({ named: null }),
            Chain::Quick | Chain::Slow | Chain::Reverting => return (404, None, Vec::new()),
        };
        (200, None, answer.to_string().into_bytes())
    }

    fn create(&mut self, json: &Json) -> Told {
        let domain = Network::Calibration.domain();
        assert_eq!(json["recordKeeper"], domain.contract.to_string());
        assert_eq!(self.set, None, "one is enough");
        let pieces = self.pieces(json);
        let permits = bytes(&json["extraData"]);
        let permits = Answer::new(&permits);
        let (create, add) = (permits.bytes(0).unwrap(), permits.bytes(1).unwrap());
        let set = Answer::new(create).word(1).unwrap();
        assert_eq!(self.numbered(set), 0, "each number is taken once");
        self.numbers.push(set);
        let named = |name| domain.create(&key(), (PAYER, PAYEE), set, &[("oleaph", name)]);
        assert!(
            ["db", "other"]
                .into_iter()
                .any(|name| create == named(name))
        );
        check(add, set, &pieces);
        if self.chain == Chain::Reverting {
            let why = "chain: failed (exit=[33], revert reason=[0xdae0340300], vm error=[])";
            return (400, None, why.into());
        }
        self.send(Order::Create(set, pieces));
        (
            201,
            Some("/pdp/data-sets/created/0x1".to_owned()),
            Vec::new(),
        )
    }

    /// The pieces that `json` names, which the provider must have.
    fn pieces(&self, json: &Json) -> Vec<PieceCid> {
        let pieces = json["pieces"].as_array().unwrap().iter().map(|piece| {
            let named = &piece["pieceCid"];
            assert_eq!(piece["subPieces"], json!([{ "subPieceCid": named }]));
            let named = named.as_str().unwrap();
            let bytes = &self.parked[named];
            PieceCid::of(bytes).unwrap()
        });
        pieces.collect()
    }

    fn send(&mut self, order: Order) {
        self.sent = self.sent.saturating_add(1);
        match self.chain {
            Chain::Quick => self.obey(order),
            Chain::Slow => self.orders.push((order, 6)),
            Chain::Refusing | Chain::Reverting | Chain::Stuck => {}
        }
    }

    /// Does what is due.
    fn go_on(&mut self) {
        for (order, wait) in std::mem::take(&mut self.orders) {
            match wait.checked_sub(1) {
                Some(wait) => self.orders.push((order, wait)),
                None => self.obey(order),
            }
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Create(set, pieces) => {
                self.set = Some(set);
                self.pieces.extend(pieces);
            }
            Order::Add(pieces) => self.pieces.extend(pieces),
            Order::Remove(pieces) => self.leaving.extend(pieces),
        }
    }

    /// What the contract answers that `call` asks.
    fn told(&self, call: &Json) -> Vec<u8> {
        let data = bytes(&call["data"]);
        let (selector, args) = data.split_at(4);
        let args = Answer::new(args);
        let to: Address = call["to"].as_str().unwrap().parse().unwrap();
        let is = |contract, name: &str| {
            to == contract && keccak(&[name.as_bytes()]).starts_with(selector)
        };
        let service = Network::Calibration.domain().contract;
        if is(service, "viewContractAddress()") {
            VIEW.word().to_vec()
        } else if is(service, "pdpVerifierAddress()") {
            VERIFIER.word().to_vec()
        } else if is(service, "serviceProviderRegistry()") {
            REGISTRY.word().to_vec()
        } else if is(service, "paymentsContractAddress()") {
            PAYMENTS.word().to_vec()
        } else if is(service, "usdfcTokenAddress()") {
            TOKEN.word().to_vec()
        } else if is(PAYMENTS, "getAccountInfoIfSettled(address,address)") {
            assert_eq!(args.word(0), Some(TOKEN.word()));
            assert_eq!(args.word(1), Some(PAYER.word()));
            [self.paid, word(1_u8), word(2_u8), word(3_u8)].concat()
        } else if is(REGISTRY, "getProviderWithProduct(uint256,uint8)") {
            assert_eq!((args.id(0), args.id(1)), (Some(4), Some(0)));
            self.provider()
        } else if is(VIEW, "clientNonces(address,uint256)") {
            assert_eq!(args.word(0), Some(PAYER.word()));
            word(self.numbered(args.word(1).unwrap())).to_vec()
        } else if is(VIEW, "getDataSet(uint256)") {
            let mut words = [[0; 32]; 13];
            words[8] = word(if args.id(0) == Some(SET) { 0_u8 } else { 99 });
            words[9] = word(4_u8);
            words.concat()
        } else {
            assert_eq!(args.id(0), Some(SET));
            if is(VERIFIER, "getActivePiecesByCursor(uint256,uint256,uint256)") {
                self.active(usize::try_from(args.id(1).unwrap()).unwrap())
            } else if is(VERIFIER, "getScheduledRemovals(uint256)") {
                encode(&[Value::list(&self.leaving, |piece| Value::number(*piece))])
            } else if is(
                VERIFIER,
                "findPieceIdsByCid(uint256,(bytes),uint256,uint256)",
            ) {
                let piece = args.tuple(1).unwrap().bytes(0).unwrap();
                let found = self
                    .pieces
                    .iter()
                    .position(|other| other.to_bytes() == piece);
                let found: Vec<Value> = found
                    .map(|at| Value::number(u64::try_from(at).unwrap()))
                    .into_iter()
                    .collect();
                encode(&[Value::List(found)])
            } else {
                panic!("{call}")
            }
        }
    }

    fn provider(&self) -> Vec<u8> {
        let url = format!("http://{}/", self.address);
        let info = Value::Tuple(vec![
            Value::number(0_u8),
            Value::Word(PAYEE.word()),
            Value::text(""),
        ]);
        let keys = ["other", "serviceURL"].map(Value::text);
        let product = Value::Tuple(vec![Value::number(0_u8), Value::List(keys.into())]);
        let values = Value::List(vec![Value::text("other"), Value::text(&url)]);
        encode(&[Value::Tuple(vec![
            Value::number(4_u8),
            info,
            product,
            values,
        ])])
    }

    /// The set numbered `number` by the payer, or 0.
    fn numbered(&self, number: Word) -> u64 {
        if self.set == Some(number) {
            return SET;
        }
        let ended = self.ended.iter().position(|ended| *ended == number);
        ended.map_or(0, |at| u64::try_from(at).unwrap().saturating_add(100))
    }

    /// The pieces from the one numbered `from` on.
    fn active(&self, from: usize) -> Vec<u8> {
        let some = self.pieces.iter().enumerate().skip(from).take(TOLD);
        let (numbers, pieces): (Vec<Value>, Vec<Value>) = some
            .map(|(at, piece)| {
                let piece = Value::Tuple(vec![Value::Bytes(piece.to_bytes())]);
                (Value::number(u64::try_from(at).unwrap()), piece)
            })
            .unzip();
        let more = u8::from(self.pieces.len() > from.saturating_add(TOLD));
        encode(&[
            Value::List(pieces),
            Value::List(numbers),
            Value::number(more),
        ])
    }
}

/// Checks that `permit` lets the provider add `pieces` to the set `set`.
fn check(permit: &[u8], set: Word, pieces: &[PieceCid]) {
    assert!(!pieces.is_empty());
    let nonce = Answer::new(permit).word(0).unwrap();
    assert_ne!(nonce, [0; 32]);
    let expected = Network::Calibration.domain();
    assert_eq!(permit, expected.add(&key(), set, nonce, pieces));
}

/// The bytes that `json` has in hex.
fn bytes(json: &Json) -> Vec<u8> {
    let digits = json.as_str().unwrap().strip_prefix("0x").unwrap();
    from_hex(digits).unwrap()
}

fn key() -> Signer {
    KEY.parse().unwrap()
}
