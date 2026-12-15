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

impl Guest for Procedures {
    fn call(name: String, names: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Result<Vec<u8>, Vec<u8>> {
        let name_ = first(&names);
        match name.as_str() {
            // Its arguments, joined.
            "echo" => Ok(args.concat()),
            // Sets the name's key to the first argument, and reads it back.
            "set-get" => {
                keys::put(&name_, b"", &first(&args)).map_err(refused)?;
                keys::get(&name_, b"").map(Option::unwrap_or_default).map_err(refused)
            }
            // Adds the first argument to the name's counter, or to the key
            // the second names.
            "add" => {
                let by = core::str::from_utf8(&first(&args))
                    .ok()
                    .and_then(|by| by.parse().ok())
                    .unwrap_or(1);
                let rest = args.get(1).map_or(&b"n"[..], Vec::as_slice);
                keys::add(&name_, rest, by)
                    .map(|sum| sum.to_string().into_bytes())
                    .map_err(refused)
            }
            // The stamina check of a game: spends the first argument from
            // the name's counter when enough is left, else replies -1.
            "spend" => {
                let cost: i64 = core::str::from_utf8(&first(&args))
                    .ok()
                    .and_then(|cost| cost.parse().ok())
                    .unwrap_or(0);
                let held = keys::get(&name_, b"n").map_err(refused)?;
                let left: i64 = held
                    .and_then(|held| core::str::from_utf8(&held).ok()?.parse().ok())
                    .unwrap_or(0);
                if left < cost {
                    return Ok(b"-1".to_vec());
                }
                keys::add(&name_, b"n", -cost)
                    .map(|sum| sum.to_string().into_bytes())
                    .map_err(refused)
            }
            // Takes the name's key, and says what it held.
            "take" => keys::take(&name_, b"").map(Option::unwrap_or_default).map_err(refused),
            // Writes three keys under the name, then lists the first two.
            "entries" => {
                for rest in [&b"a"[..], b"b", b"c"] {
                    keys::put(&name_, rest, rest).map_err(refused)?;
                }
                let listed = keys::entries(&name_, b"", None, 2).map_err(refused)?;
                Ok(listed.into_iter().flat_map(|(rest, value)| [rest, value]).flatten().collect())
            }
            // Writes, then fails: none of its writes apply.
            "write-then-fail" => {
                keys::put(&name_, b"", b"lost").map_err(refused)?;
                Err(b"failed on purpose".to_vec())
            }
            // Reads a name it does not declare.
            "stray" => keys::get(b"elsewhere", b"").map(|_| Vec::new()).map_err(refused),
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
