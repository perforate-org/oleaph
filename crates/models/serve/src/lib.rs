//! A server of a language model, for the apps of Oleaph and for anything else
//! that speaks the API of `OpenAI`.
//!
//! What it answers depends, to the bit, on the request and the files of the model
//! alone, if the request has a `seed` or the temperature 0: not on the machine,
//! nor on what else the server is asked meanwhile (`oleaph-canon`). So the
//! members of a `bft` shard, each with a server of its own, can check each
//! other's answers: they send what else an answer is made of in `oleaph-asked`,
//! and are told in `oleaph-worked` what only who computed the answer knows.

mod chat;
mod desk;
mod fault;
mod origin;
mod reply;
mod server;
mod talk;
mod telling;
mod template;
#[cfg(test)]
mod tests;
mod words;

pub use desk::Desk;
pub use server::{Key, Server};
pub use talk::{Mute, Talk};
