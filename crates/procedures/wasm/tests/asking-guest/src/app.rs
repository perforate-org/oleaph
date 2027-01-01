//! The app: its procedure asks each of its arguments of the engine. One that
//! begins with `~` it asks for an answer that may be kept, one that begins with
//! `=` it has itself work out as a result, by the name that is the next letter,
//! and one that begins with `+` it keeps.

use std::sync::atomic::{AtomicU32, Ordering};

use oleaph_procedure::__bindings::Guest;
use oleaph_procedure::__bindings::oleaph::db::cards::Card;
use oleaph_procedure::{Call, Failed, Map};

mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        inline: "package oleaph:guest; world asking { import oleaph:db/gql@0.1.0; import oleaph:db/cached@0.1.0; import oleaph:db/results@0.1.0; }",
        world: "oleaph:guest/asking",
        generate_all,
    });
}

use bindings::oleaph::db::{cached, gql, results};

/// What is kept.
fn kept() -> Map<String, String> {
    Map::named("kept")
}

/// How many results the instance came to.
static RESULTS: AtomicU32 = AtomicU32::new(0);

struct App;

/// What the engine answers to `asked`, whichever way it is asked.
fn query(asked: &[u8]) -> Result<Vec<u8>, Failed> {
    let answered = match asked.strip_prefix(b"~") {
        Some(asked) => cached::query(asked),
        None => gql::query(asked, gql::Eyes::App),
    };
    answered.map_err(|failure| Failed::with(failure.message))
}

/// The result that `asked` names.
fn result(asked: &str) -> Result<Vec<u8>, Failed> {
    let (name, argument) = asked.split_at(asked.len().min(1));
    let told = results::get(name, argument.as_bytes());
    told.map_err(|why| Failed::with(why))
}

/// Works out the result `name` for `argument`.
fn work(mut call: Call) -> Result<Vec<u8>, Failed> {
    let (name, argument) = (call.text(0)?, call.text(1)?);
    let nth = RESULTS.fetch_add(1, Ordering::Relaxed) + 1;
    Ok(match name.as_str() {
        // What is kept, and how many results the instance came to.
        "k" => {
            let value = call.query().get(&kept(), &argument)?;
            format!("{nth} {}", value.unwrap_or_default()).into_bytes()
        }
        "w" => call.update().put(&kept(), &argument, &argument).map(|_| Vec::new())?,
        "t" => call.query().now().to_string().into_bytes(),
        "c" => format!("{:?}", call.query().caller()).into_bytes(),
        // A result within another, for each letter of the argument, whose
        // failure is no failure of this one after a `?`.
        "n" => match argument.strip_prefix('?') {
            Some(inner) => result(inner).unwrap_or_else(|_| b"none".to_vec()),
            None if argument.is_empty() => b"deep".to_vec(),
            None => result(&format!("n{}", &argument[1..]))?,
        },
        "q" => query(argument.as_bytes())?,
        "h" => {
            let bytes = vec![1_u8; argument.parse().map_err(|_| Failed::with("no number"))?];
            bytes.len().to_string().into_bytes()
        }
        "l" => loop {
            std::hint::spin_loop();
        },
        _ => return Err(Failed::with(format!("no result {name}"))),
    })
}

impl App {
    /// What the procedure replies.
    fn replied(mut call: Call) -> Result<Vec<u8>, Failed> {
        if call.name() == "oleaph:result" {
            return work(call);
        }
        let mut told = Vec::new();
        for asked in call.args().to_vec() {
            told.push(match asked.split_first() {
                Some((b'=', asked)) => result(&String::from_utf8_lossy(asked))?,
                Some((b'+', key)) => {
                    let key = String::from_utf8_lossy(key).into_owned();
                    call.update().put(&kept(), &key, &key)?;
                    Vec::new()
                }
                _ => query(&asked)?,
            });
        }
        Ok(told.join(&b'\n'))
    }
}

/// It exports its procedures by hand: the SDK would answer for the results
/// itself.
impl Guest for App {
    fn call(name: String, prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Result<Vec<u8>, Vec<u8>> {
        Self::replied(Call::__new(name, prefixes, args)).map_err(Failed::into_bytes)
    }

    fn catalog() -> Vec<Card> {
        Vec::new()
    }
}

oleaph_procedure::__bindings::__export!(App);
