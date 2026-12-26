//! The app: its procedure asks each of its arguments of the engine.

use oleaph_procedure::{Call, Failed, Procedures};

mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        inline: "package oleaph:guest; world asking { import oleaph:db/gql@0.1.0; }",
        world: "oleaph:guest/asking",
        generate_all,
    });
}

struct App;

impl Procedures for App {
    fn call(call: Call) -> Result<Vec<u8>, Failed> {
        let ask = |asked: &Vec<u8>| bindings::oleaph::db::gql::query(asked, bindings::oleaph::db::gql::Eyes::App);
        let told: Result<Vec<_>, _> = call.args().iter().map(ask).collect();
        told.map(|told| told.join(&b'\n')).map_err(|failure| Failed::with(failure.message))
    }
}

oleaph_procedure::procedures!(App);
