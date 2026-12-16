//! What a store holds for a call, and the host side of the `oleaph:db`
//! world.

use oleaph_storage::Deadline;
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

use crate::limits::Limits;
use crate::mailbox::Mailbox;
use crate::serve::{self, Within};

wasmtime::component::bindgen!({
    path: "wit",
    world: "procedures",
    imports: { default: async },
    exports: { default: async },
});

pub(crate) use oleaph::db::keys::Refusal;

/// What a store holds while a call runs.
pub(crate) struct Host {
    mailbox: Mailbox,
    now: Deadline,
    limits: StoreLimits,
}

impl Host {
    /// A call's store data: its mailbox, the moment it runs at, and how
    /// much memory it may hold.
    pub(crate) fn new(mailbox: Mailbox, now: Deadline, limits: &Limits) -> Self {
        Self {
            mailbox,
            now,
            limits: StoreLimitsBuilder::new()
                .memory_size(limits.memory())
                .build(),
        }
    }

    /// What limits the store's memory.
    pub(crate) fn limits(&mut self) -> &mut dyn ResourceLimiter {
        &mut self.limits
    }
}

impl oleaph::db::keys::Host for Host {
    async fn get(&mut self, name: Vec<u8>, rest: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::get(session, call, &name, &rest))
            .await
    }

    async fn put(
        &mut self,
        name: Vec<u8>,
        rest: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::put(session, call, &name, &rest, value))
            .await
    }

    async fn take(&mut self, name: Vec<u8>, rest: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::take(session, call, &name, &rest))
            .await
    }

    async fn add(&mut self, name: Vec<u8>, rest: Vec<u8>, by: i64) -> Result<i64, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::add(session, call, &name, &rest, by))
            .await
    }

    async fn entries(
        &mut self,
        name: Vec<u8>,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let within = Within::new(name, start, end, limit);
        self.mailbox
            .ask(move |session, call| serve::entries(session, call, &within))
            .await
    }
}

impl oleaph::db::clock::Host for Host {
    async fn now(&mut self) -> u64 {
        self.now.millis()
    }
}
