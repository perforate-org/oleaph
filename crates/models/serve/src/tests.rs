#![expect(
    clippy::arithmetic_side_effects,
    reason = "a test that overflows fails"
)]

mod made_up;
mod reply;
mod server;
mod talk;
