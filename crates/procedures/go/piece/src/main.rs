//! What the build of a Go app does in Rust. `oleaph-go` runs it in Wasm, so that it is one file for
//! every machine:
//!
//! - `instrument <core> <out>`: the app's core module, exporting what tells its state;
//! - `finish <core> <memory> <globals> <room> <shared> <wit> <out>`: the component of the
//!   app as it stands with that state.

mod adapted;
mod snapshot;

use std::error::Error;
use std::fs;

use wasi_preview1_component_adapter_provider::{
    WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME as ADAPTER,
    WASI_SNAPSHOT_PREVIEW1_REACTOR_ADAPTER as REACTOR,
};
use wasm_encoder::{ComponentSection as _, CustomSection, Encode as _};
use wit_component::{ComponentEncoder, StringEncoding};
use wit_parser::Resolve;

/// The world of `wit` that apps are of.
const WORLD: &str = "app";

/// The custom section of a component that says how many of the first functions of its main module are
/// the standard library's: `oleaph-wasm` reads it (`components::based`).
const SHARED: &str = "oleaph:shared";

/// What went wrong, for who builds the app to read.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(
        "usage: instrument <core> <out> | finish <core> <memory> <globals> <room> <shared> <wit> <out>"
    )]
    Usage,
    #[error("wizer: {0}")]
    Wizer(String),
    #[error("the state of the app does not fit it: {0}")]
    State(&'static str),
    #[error("component: {0}")]
    Component(String),
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["instrument", core, out] => fs::write(out, snapshot::instrumented(&fs::read(core)?)?)?,
        ["finish", core, memory, globals, room, shared, wit, out] => {
            let state = snapshot::State::read(fs::read(memory)?, &fs::read_to_string(globals)?)?;
            let kept = snapshot::kept(&fs::read(core)?, state)?;
            let mut core = adapted::adapted(&kept, room.parse()?)?;
            let mut resolve = Resolve::default();
            let component = |why: &dyn std::fmt::Debug| Failure::Component(format!("{why:?}"));
            let (package, _) = resolve.push_dir(wit).map_err(|why| component(&why))?;
            let world = resolve
                .select_world(&[package], Some(WORLD))
                .map_err(|why| component(&why))?;
            wit_component::embed_component_metadata(
                &mut core,
                &resolve,
                world,
                StringEncoding::UTF8,
                false,
            )
            .map_err(|why| component(&why))?;
            let mut app = ComponentEncoder::default()
                .validate(true)
                .module(&core)
                .and_then(|app| app.adapter(ADAPTER, REACTOR))
                .and_then(|app| app.encode())
                .map_err(|why| component(&why))?;
            shares(&mut app, shared.parse()?);
            fs::write(out, app)?;
        }
        _ => return Err(Failure::Usage.into()),
    }
    Ok(())
}

/// Says in the component `app` that the first `functions` of its main module are shared.
fn shares(app: &mut Vec<u8>, functions: u32) {
    let mut count = Vec::new();
    functions.encode(&mut count);
    let section = CustomSection {
        name: SHARED.into(),
        data: count.into(),
    };
    app.push(section.id());
    section.encode(app);
}
