//! An app that asks GQL of the engine it links, as an app in Rust does, and
//! of the one it carries, as an app in JavaScript does.

use oleaph_gql::{Statement, frame};
use oleaph_procedure::{Call, Failed, Procedures, Update};

mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        inline: "package oleaph:guest; world asking { import oleaph:db/gql@0.1.0; }",
        world: "oleaph:guest/asking",
        generate_all,
    });
}

use bindings::oleaph::db::gql as carried;

struct Guest;

/// What the engine linked here answers to the query of the frame `asked`.
fn linked(update: &mut Update<'_>, asked: &[u8]) -> Result<Vec<u8>, String> {
    let asked = Statement::decode(asked).map_err(|error| error.to_string())?;
    let (text, parameters) = asked.query();
    let answer = update.gql(text, parameters.clone());
    let answer = answer.map_err(|error| error.to_string())?;
    frame::answer(&answer).map_err(|error| error.to_string())
}

impl Procedures for Guest {
    /// Answers the last of the queries its arguments are, having asked each.
    fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
        let args = call.args().to_vec();
        let name = call.name().to_owned();
        let mut update = call.update();
        let mut answer = Err("nothing asked".to_owned());
        for asked in &args {
            answer = match name.as_str() {
                "linked" => linked(&mut update, asked),
                _ => carried::query(asked),
            };
        }
        answer.map_err(Failed::with)
    }
}

oleaph_procedure::procedures!(Guest);
