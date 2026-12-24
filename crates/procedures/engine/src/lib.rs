//! The GQL engine that an app carries: a component of the world `querying`
//! of `oleaph:db`.
//!
//! A Rust app links the engine by `oleaph-procedure`'s feature `gql`. An app
//! in JavaScript has it beside its own component, where the host finds it,
//! compiles it once for all the apps that carry the same one, and runs it
//! within the call that asks. `build.sh` builds it.

use oleaph_gql::{Statement, frame};
use oleaph_procedure::gql;

#[expect(
    unsafe_code,
    clippy::mem_forget,
    clippy::same_length_and_capacity,
    reason = "wit-bindgen generates this code, which takes the query and lends the answer"
)]
mod bindings {
    wit_bindgen::generate!({
        path: "../wasm/wit",
        world: "querying",
        generate_all,
    });

    export!(Engine);

    use super::Engine;
}

struct Engine;

impl bindings::exports::oleaph::db::gql::Guest for Engine {
    fn query(asked: Vec<u8>) -> Result<Vec<u8>, String> {
        let asked = Statement::decode(&asked).map_err(|error| error.to_string())?;
        let (text, parameters) = asked.query();
        let answer = gql::write(text, parameters);
        let answer = answer.map_err(|error| error.to_string())?;
        frame::answer(&answer).map_err(|error| error.to_string())
    }
}
