//! The GQL engine that an app carries: a component of the world `querying`
//! of `oleaph:db`.
//!
//! A Rust app links the engine by `oleaph-procedure`'s feature `gql`. An app
//! in JavaScript has it beside its own component, where the host finds it,
//! compiles it once for all the apps that carry the same one, and runs it
//! within the call that asks. `build.sh` builds it.

use oleaph_gql::{Cause, Statement, frame};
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

use bindings::exports::oleaph::db::gql::{Code, Eyes, Failure, Guest};

/// A failure of the kind `cause`, which `why` explains to a person.
fn failure(cause: Cause, why: &impl ToString) -> Failure {
    let code = match cause {
        Cause::Unfit => Code::InvalidArgument,
        Cause::Taken => Code::AlreadyExists,
        Cause::Missing => Code::NodeNotFound,
        Cause::Mistyped => Code::TypeMismatch,
        Cause::Undeclared => Code::ConstraintViolation,
        Cause::Full => Code::LimitExceeded,
        Cause::Failed => Code::QueryFailed,
        Cause::Refused => Code::Rejected,
        Cause::Damaged | _ => Code::Internal,
    };
    Failure {
        code,
        message: why.to_string(),
    }
}

impl Guest for Engine {
    fn query(asked: Vec<u8>, eyes: Eyes) -> Result<Vec<u8>, Failure> {
        let statement = Statement::decode(&asked);
        let statement = statement.map_err(|error| failure(Cause::from(&error), &error))?;
        let answer = match eyes {
            Eyes::App => gql::write(&statement),
            Eyes::Caller => gql::write_for_caller(&statement),
        };
        let answer = answer.map_err(|error| failure(error.why(), &error))?;
        frame::answer(&answer).map_err(|error| failure(Cause::Damaged, &error))
    }
}
