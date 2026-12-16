//! Procedures the tests of `oleaph-wasm` call, one for each thing a
//! procedure may do or try.

wit_bindgen::generate!({ path: "../../wit", world: "procedures" });

use oleaph::db::{clock, keys};

struct Procedures;

/// What a refusal replies.
fn refused(refusal: keys::Refusal) -> Vec<u8> {
    let why = match refusal {
        keys::Refusal::Undeclared => "undeclared",
        keys::Refusal::ReadOnly => "read-only",
        keys::Refusal::NotAnInteger => "not an integer",
        keys::Refusal::Overflow => "overflow",
    };
    format!("refused: {why}").into_bytes()
}

/// The first of `list`, or nothing.
fn first(list: &[Vec<u8>]) -> Vec<u8> {
    list.first().cloned().unwrap_or_default()
}

/// The key `rest` under `prefix`.
fn key(prefix: &[u8], rest: &[u8]) -> Vec<u8> {
    [prefix, rest].concat()
}

/// Just past the keys under `prefix`, if any key is.
fn past(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut past = prefix.to_vec();
    while let Some(last) = past.pop() {
        if let Some(raised) = last.checked_add(1) {
            past.push(raised);
            return Some(past);
        }
    }
    None
}

impl Guest for Procedures {
    fn call(name: String, prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Result<Vec<u8>, Vec<u8>> {
        let prefix = first(&prefixes);
        let at = |rest: &[u8]| key(&prefix, rest);
        match name.as_str() {
            // Its arguments, joined.
            "echo" => Ok(args.concat()),
            // Sets the prefix's key to the first argument, and reads it back.
            "set-get" => {
                keys::put(&at(b""), &first(&args)).map_err(refused)?;
                keys::get(&at(b"")).map(Option::unwrap_or_default).map_err(refused)
            }
            // Adds the first argument to the prefix's counter, or to the key
            // the second names.
            "add" => {
                let by = core::str::from_utf8(&first(&args))
                    .ok()
                    .and_then(|by| by.parse().ok())
                    .unwrap_or(1);
                let rest = args.get(1).map_or(&b"n"[..], Vec::as_slice);
                keys::add(&at(rest), by)
                    .map(|sum| sum.to_string().into_bytes())
                    .map_err(refused)
            }
            // The stamina check of a game: spends the first argument from
            // the prefix's counter when enough is left, else replies -1.
            "spend" => {
                let cost: i64 = core::str::from_utf8(&first(&args))
                    .ok()
                    .and_then(|cost| cost.parse().ok())
                    .unwrap_or(0);
                let held = keys::get(&at(b"n")).map_err(refused)?;
                let left: i64 = held
                    .and_then(|held| core::str::from_utf8(&held).ok()?.parse().ok())
                    .unwrap_or(0);
                if left < cost {
                    return Ok(b"-1".to_vec());
                }
                keys::add(&at(b"n"), -cost)
                    .map(|sum| sum.to_string().into_bytes())
                    .map_err(refused)
            }
            // Takes the prefix's key, and says what it held.
            "take" => keys::take(&at(b"")).map(Option::unwrap_or_default).map_err(refused),
            // Writes three keys under the prefix, then lists the first two.
            "entries" => {
                for rest in [&b"a"[..], b"b", b"c"] {
                    keys::put(&at(rest), rest).map_err(refused)?;
                }
                let listed = keys::entries(&prefix, past(&prefix).as_deref(), 2).map_err(refused)?;
                Ok(listed.into_iter().flat_map(|(key, value)| [key, value]).flatten().collect())
            }
            // Writes, then fails: none of its writes apply.
            "write-then-fail" => {
                keys::put(&at(b""), b"lost").map_err(refused)?;
                Err(b"failed on purpose".to_vec())
            }
            // Reads a key under no prefix it declares.
            "stray" => keys::get(b"elsewhere").map(|_| Vec::new()).map_err(refused),
            // The shard's clock.
            "now" => Ok(clock::now().to_string().into_bytes()),
            // A NaN made at run time, as its bits.
            "nan" => {
                let zero = core::hint::black_box(0.0_f64);
                Ok((zero / zero).to_bits().to_be_bytes().to_vec())
            }
            // Runs until its fuel ends.
            "spin" => loop {
                core::hint::black_box(());
            },
            // Asks for more memory than a call may hold.
            "grow" => Ok(vec![0_u8; 64 << 20].into_iter().take(1).collect()),
            _ => Err(b"no such procedure".to_vec()),
        }
    }
}

export!(Procedures);
