//! An app that asks GQL and SQL of the engine it links, as an app in Rust does, and
//! of the one it carries, as an app in JavaScript does.

use oleaph_gql::{Statement, frame};
use oleaph_procedure::gql::{Answer, Error, Value};
use oleaph_procedure::{Call, Failed, Procedures, Update};

mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        inline: "package oleaph:guest; world asking { import oleaph:db/gql@0.1.0; }",
        world: "oleaph:guest/asking",
        generate_all,
    });
}

use bindings::oleaph::db::gql::{self as engine, Eyes};

struct Guest;

/// What the engine linked here answers to the query of the frame `asked`.
fn linked(update: &mut Update<'_>, asked: &[u8]) -> Result<Vec<u8>, String> {
    let statement = Statement::decode(asked).map_err(|error| error.to_string())?;
    let answer = update.ask(&statement);
    let answer = answer.map_err(|error| error.to_string())?;
    frame::answer(&answer).map_err(|error| error.to_string())
}

/// The same, of what the node may keep of it.
fn kept(update: &Update<'_>, asked: &[u8]) -> Result<Vec<u8>, String> {
    let statement = Statement::decode(asked).map_err(|error| error.to_string())?;
    let (text, parameters) = statement.query();
    let answer = update.cached().gql(text.as_str(), parameters.clone());
    let answer = answer.map_err(|error| error.to_string())?;
    frame::answer(&answer).map_err(|error| error.to_string())
}

/// The same of what whoever made the call may see and change.
fn linked_for_caller(update: &mut Update<'_>, asked: &[u8]) -> Result<Vec<u8>, String> {
    let statement = Statement::decode(asked).map_err(|error| error.to_string())?;
    let answer = update.for_caller().ask(&statement);
    let answer = answer.map_err(|error| error.to_string())?;
    frame::answer(&answer).map_err(|error| error.to_string())
}

/// What the engine carried here answers to `eyes`.
fn carried(asked: &[u8], eyes: Eyes) -> Result<Vec<u8>, String> {
    engine::query(asked, eyes).map_err(|failure| failure.message)
}

/// The frame of what `ask` answers to the first of `args`, SQL whose
/// parameters are the others.
fn sql(
    args: &[Vec<u8>],
    ask: impl FnOnce(&str, Vec<Value>) -> Result<Answer, Error>,
) -> Result<Vec<u8>, Failed> {
    let args = args.iter().map(|arg| String::from_utf8_lossy(arg).into_owned());
    let mut args = args.collect::<Vec<_>>().into_iter();
    let text = args.next().unwrap_or_default();
    let answer = ask(&text, args.map(Value::Text).collect())?;
    frame::answer(&answer).map_err(|error| Failed::with(error.to_string()))
}

impl Procedures for Guest {
    /// Answers the last of the queries its arguments are, having asked each.
    fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
        let args = call.args().to_vec();
        let name = call.name().to_owned();
        match name.as_str() {
            "select" => return sql(&args, |text, given| call.query().sql(text, given)),
            "shown" => {
                return sql(&args, |text, given| {
                    call.query().for_caller().sql(text, given)
                });
            }
            "edit" => return sql(&args, |text, given| call.update().sql(text, given)),
            _ => {}
        }
        let mut update = call.update();
        let mut answer = Err("nothing asked".to_owned());
        for asked in &args {
            answer = match name.as_str() {
                "linked" => linked(&mut update, asked),
                "kept" => kept(&update, asked),
                "linked for the caller" => linked_for_caller(&mut update, asked),
                "carried for the caller" => carried(asked, Eyes::Caller),
                _ => carried(asked, Eyes::App),
            };
        }
        answer.map_err(Failed::with)
    }
}

oleaph_procedure::procedures!(Guest);
