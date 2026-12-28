//! The engine: the first byte of a query says what it asks of the host, and
//! its answer is what the host told, as it prints.
//!
//! `c` asks for the names, `g` for what the caller may see, `r` makes the
//! reads that follow, `v` asks for the record of the node, and of its edge
//! if it is not all ones, in each 16 bytes that follow, and `n` lists the
//! nodes, of the label that follows if one does. `i` asks for the entries
//! of indexes in each stretch that follows, the length of a key before it
//! and then the key, twice. `p` asks for a page of partition 1 in each that
//! follows, whose entries the first byte limits, from the last if its
//! highest bit is set. `l` gives a number to the name of a label of nodes,
//! or `e` to one of edges, that follows, and `m` makes the changes of the
//! outline that follows. `w` asks what time it is, `d` for a drawn number,
//! and `q` for as many numbers as the first byte says of the sequence that
//! follows. Anything else asks nothing: how many queries the instance was
//! asked, this one included, and the query.

use std::cell::Cell;

wit_bindgen::generate!({
    path: "../../wit",
    world: "querying",
    generate_all,
});

use exports::oleaph::db::gql::{Code, Eyes, Failure, Guest};
use oleaph::db::engine as host;

struct Engine;

thread_local! {
    static ASKED: Cell<u32> = const { Cell::new(0) };
}

/// The number `bytes` are.
fn number(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

/// The key at the start of `bytes`, its length before it, and what follows.
fn key(bytes: &[u8]) -> (Vec<u8>, &[u8]) {
    let (long, after) = bytes.split_first().expect("a key");
    let (key, after) = after.split_at(usize::from(*long));
    (key.to_vec(), after)
}

/// That `message` came of what was asked.
fn failed(message: &str) -> Failure {
    Failure { code: Code::QueryFailed, message: message.to_owned() }
}

impl Guest for Engine {
    fn query(asked: Vec<u8>, _: Eyes) -> Result<Vec<u8>, Failure> {
        ASKED.set(ASKED.get() + 1);
        let (kind, rest) = asked.split_first().ok_or_else(|| failed("nothing asked"))?;
        let told = match kind {
            b'c' => host::catalog().map(|held| format!("{held:?}")),
            b'g' => host::allowed().map(|held| format!("{held:?}")),
            b'r' => return host::read(rest).map_err(|refusal| failed(refusal.name())),
            b'v' => {
                let of = rest.chunks(16).map(|of| {
                    let (node, edge) = of.split_at(8);
                    let edge = Some(number(edge)).filter(|edge| *edge != u64::MAX);
                    (number(node), edge)
                });
                host::records(&of.collect::<Vec<_>>()).map(|held| format!("{held:?}"))
            }
            b'n' => {
                let label = (!rest.is_empty()).then(|| number(rest) as u16);
                host::nodes(label).map(|listed| format!("{listed:?}"))
            }
            b'p' => {
                let mut rest = rest;
                let mut pages = Vec::new();
                while let Some((most, after)) = rest.split_first() {
                    let (start, after) = key(after);
                    let (end, after) = key(after);
                    let order = if most & 0x80 == 0 {
                        host::Order::Ascending
                    } else {
                        host::Order::Descending
                    };
                    let most = u32::from(most & 0x7F);
                    pages.push(host::Page { partition: 1, start, end, order, most });
                    rest = after;
                }
                host::pages(&pages).map(|told| {
                    let told = told.iter().map(|paged| (&paged.mark, &paged.entries));
                    format!("{:?}", told.collect::<Vec<_>>())
                })
            }
            b'i' => {
                let mut rest = rest;
                let mut keys = Vec::new();
                while !rest.is_empty() {
                    let (key, after) = key(rest);
                    keys.push(key);
                    rest = after;
                }
                let of = keys.chunks(2).map(|of| (of[0].clone(), of[1].clone()));
                let listing = host::entries(&of.collect::<Vec<_>>());
                listing.map(|listing| format!("{:?} {:?}", listing.mark, listing.entries))
            }
            b'l' | b'e' => {
                let name = String::from_utf8_lossy(rest).into_owned();
                let named = if *kind == b'l' {
                    host::Named::NodeLabel(name)
                } else {
                    host::Named::EdgeLabel(name)
                };
                host::learn(&[named]).map(|()| "learnt".to_owned())
            }
            b'q' => {
                let (count, sequence) = rest.split_first().expect("how many");
                host::numbers(sequence, u32::from(*count)).map(|last| last.to_string())
            }
            b's' => {
                let (number, sequence) = rest.split_first().expect("which number");
                let set = host::resume(sequence, i64::from(*number), host::Resuming::After);
                set.map(|()| "set".to_owned())
            }
            b'd' => host::draw().map(|drawn| format!("{drawn:?}")),
            b'w' => Ok(host::now().to_string()),
            b'm' => host::change(rest).map(|placed| format!("{placed:?}")),
            _ => Ok(format!("{} {}", ASKED.get(), String::from_utf8_lossy(&asked))),
        };
        told.map(String::into_bytes).map_err(|refusal| failed(refusal.name()))
    }
}

export!(Engine);
