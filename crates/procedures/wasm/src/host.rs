//! What a store holds for a call, and the host side of the `oleaph:db`
//! world.

mod edit;
mod engine;
mod graph;
mod objects;
pub(crate) mod printed;
mod reach;
mod serve;

use std::time::Duration;

use oleaph_storage::{Caller, Deadline, Ends, Heap, Order};
use wasmtime::ResourceLimiter;
use wasmtime::component::Instance;

use crate::heap::Held;
use crate::mailbox::Mailbox;
use objects::Objects;
use serve::{Naming, Within};

wasmtime::component::bindgen!({
    path: "wit",
    world: "procedures",
    imports: { default: async },
    exports: { default: async },
});

pub(crate) use oleaph::db::channels::{Message as Said, Refusal as Unpublished};
pub(crate) use oleaph::db::keys::Refusal;
use oleaph::db::objects::{Fault, Object, Upload, Voucher, When};
pub(crate) use oleaph::db::outcalls::{
    Message, Method as Asked, Refusal as Unsent, Request, Timer, Unsent as Untold,
};
pub(crate) use oleaph::db::search::{Hit as Found, Refusal as Unfound};

/// What a store holds while a call runs.
pub(crate) struct Host {
    mailbox: Mailbox,
    now: Deadline,
    caller: Caller,
    held: Held,
    /// The engine the call's app carries, once the call asked it.
    engine: Option<Instance>,
    /// How often an engine had something drawn.
    draws: u64,
}

/// What a store holds while a component runs, whichever world it is of.
pub(crate) trait Hosting: Send + 'static {
    /// The host's part of it.
    fn host(&mut self) -> &mut Host;
}

impl Hosting for Host {
    fn host(&mut self) -> &mut Host {
        self
    }
}

impl Host {
    /// A call's store data: its mailbox, the moment it runs at and who
    /// made it, and how much memory it may hold.
    pub(crate) fn new(mailbox: Mailbox, (now, caller): (Deadline, Caller), heap: Heap) -> Self {
        Self {
            mailbox,
            now,
            caller,
            held: Held::within(heap),
            engine: None,
            draws: 0,
        }
    }

    /// Counts one more thing that an engine has drawn: how many there were
    /// before.
    const fn drawn(&mut self) -> u64 {
        let before = self.draws;
        self.draws = before.saturating_add(1);
        before
    }

    /// The instance of the engine the call's app carries, once the call asked
    /// it: one instance answers all that a call asks.
    pub(crate) const fn engine(&mut self) -> &mut Option<Instance> {
        &mut self.engine
    }

    /// The moment the call runs at.
    pub(crate) const fn moment(&self) -> Deadline {
        self.now
    }

    /// What limits the store's memory.
    pub(crate) fn limits(&mut self) -> &mut dyn ResourceLimiter {
        &mut self.held
    }

    /// Where its host calls leave what they ask of the session.
    pub(crate) const fn mailbox(&self) -> &Mailbox {
        &self.mailbox
    }

    /// The catalog of objects as the call's app reaches it.
    async fn objects(&self) -> Result<Objects, Fault> {
        Objects::of(self.mailbox.clone(), self.now).await
    }

    // What each key interface asks of the session, named as `naming` says.
    async fn get_as(&self, naming: Naming, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::get(session, call, naming, &key))
            .await
    }

    async fn put_as(
        &self,
        naming: Naming,
        key: Vec<u8>,
        lived: (Vec<u8>, Ends),
    ) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::put(session, call, naming, &key, lived))
            .await
    }

    async fn take_as(&self, naming: Naming, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::take(session, call, naming, &key))
            .await
    }

    async fn add_as(&self, naming: Naming, key: Vec<u8>, by: i64) -> Result<i64, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::add(session, call, naming, &key, by))
            .await
    }

    async fn remove_entries_as(&self, naming: Naming, within: Within) -> Result<u32, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::remove_entries(session, call, naming, &within))
            .await
    }

    async fn entries_as(
        &self,
        naming: Naming,
        order: Order,
        within: Within,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        self.mailbox
            .ask(move |session, call| serve::entries(session, call, naming, (order, &within)))
            .await
    }
}

/// The cards interface holds types alone: it asks the host nothing.
impl oleaph::db::cards::Host for Host {}

impl oleaph::db::keys::Host for Host {
    async fn get(&mut self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.get_as(Naming::Own, key).await
    }

    async fn put(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.put_as(Naming::Own, key, (value, Ends::Never)).await
    }

    async fn put_expiring(
        &mut self,
        key: Vec<u8>,
        value: Vec<u8>,
        expires_in: u64,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        let ends = Ends::After(Duration::from_millis(expires_in));
        self.put_as(Naming::Own, key, (value, ends)).await
    }

    async fn take(&mut self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.take_as(Naming::Own, key).await
    }

    async fn add(&mut self, key: Vec<u8>, by: u64) -> Result<i64, Refusal> {
        self.add_as(Naming::Own, key, by.cast_signed()).await
    }

    async fn entries(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let within = Within::new(start, end, limit);
        self.entries_as(Naming::Own, Order::Ascending, within).await
    }

    async fn entries_back(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let within = Within::new(start, end, limit);
        self.entries_as(Naming::Own, Order::Descending, within)
            .await
    }

    async fn remove_entries(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<u32, Refusal> {
        let within = Within::new(start, end, limit);
        self.remove_entries_as(Naming::Own, within).await
    }
}

impl oleaph::db::shared::Host for Host {
    async fn get(&mut self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.get_as(Naming::Shared, key).await
    }

    async fn put(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.put_as(Naming::Shared, key, (value, Ends::Never)).await
    }

    async fn put_expiring(
        &mut self,
        key: Vec<u8>,
        value: Vec<u8>,
        expires_in: u64,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        let ends = Ends::After(Duration::from_millis(expires_in));
        self.put_as(Naming::Shared, key, (value, ends)).await
    }

    async fn take(&mut self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Refusal> {
        self.take_as(Naming::Shared, key).await
    }

    async fn add(&mut self, key: Vec<u8>, by: u64) -> Result<i64, Refusal> {
        self.add_as(Naming::Shared, key, by.cast_signed()).await
    }

    async fn entries(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let within = Within::new(start, end, limit);
        self.entries_as(Naming::Shared, Order::Ascending, within)
            .await
    }

    async fn entries_back(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let within = Within::new(start, end, limit);
        self.entries_as(Naming::Shared, Order::Descending, within)
            .await
    }

    async fn remove_entries(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<u32, Refusal> {
        let within = Within::new(start, end, limit);
        self.remove_entries_as(Naming::Shared, within).await
    }
}

impl oleaph::db::search::Host for Host {
    async fn find(
        &mut self,
        query: String,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
    ) -> Result<Vec<Found>, Unfound> {
        let within = Within::new(start, end, limit);
        self.mailbox
            .ask(move |session, call| Ok(serve::find(session, call, query, &within)))
            .await
    }
}

impl oleaph::db::objects::Host for Host {
    async fn create(&mut self, bucket: String) -> Result<(), Fault> {
        self.objects().await?.create(&bucket).await
    }

    async fn head(&mut self, bucket: String, key: String) -> Result<Object, Fault> {
        self.objects().await?.head(&bucket, &key).await
    }

    async fn read(&mut self, bucket: String, key: String) -> Result<Vec<u8>, Fault> {
        self.objects().await?.read(&bucket, &key).await
    }

    async fn put(
        &mut self,
        bucket: String,
        key: String,
        upload: Upload,
        when: When,
    ) -> Result<Object, Fault> {
        let objects = self.objects().await?;
        objects.put((&bucket, &key), upload, when).await
    }

    async fn delete(&mut self, bucket: String, key: String) -> Result<(), Fault> {
        self.objects().await?.delete(&bucket, &key).await
    }

    async fn list(
        &mut self,
        bucket: String,
        prefix: String,
        after: String,
        limit: u32,
    ) -> Result<Vec<(String, Object)>, Fault> {
        let objects = self.objects().await?;
        objects.list(&bucket, (prefix, after), limit).await
    }

    async fn vouch(&mut self, bucket: String, id: Vec<u8>, voucher: Voucher) -> Result<(), Fault> {
        self.objects().await?.vouch((&bucket, &id), voucher).await
    }

    async fn revoke(&mut self, bucket: String, id: Vec<u8>) -> Result<(), Fault> {
        self.objects().await?.revoke(&bucket, &id).await
    }

    async fn open(&mut self, bucket: String, key: String, until: u64) -> Result<(), Fault> {
        self.objects().await?.open((&bucket, &key), until).await
    }

    async fn close(&mut self, bucket: String, key: String) -> Result<(), Fault> {
        self.objects().await?.close(&bucket, &key).await
    }
}

impl oleaph::db::outcalls::Host for Host {
    async fn send(&mut self, request: Request) -> Result<(), Unsent> {
        self.mailbox
            .ask(move |session, call| Ok(serve::send(session, call, request)))
            .await
    }

    async fn send_message(&mut self, message: Message) -> Result<(), Untold> {
        self.mailbox
            .ask(move |session, call| Ok(serve::tell(session, call, message)))
            .await
    }

    async fn schedule(&mut self, timer: Timer) -> Result<(), Unsent> {
        self.mailbox
            .ask(move |session, call| Ok(serve::schedule(session, call, timer)))
            .await
    }
}

impl oleaph::db::channels::Host for Host {
    async fn publish(&mut self, channel: String, message: Said) -> Result<(), Unpublished> {
        self.mailbox
            .ask(move |session, call| Ok(serve::publish(session, call, &channel, message)))
            .await
    }
}

impl oleaph::db::clock::Host for Host {
    async fn now(&mut self) -> u64 {
        self.now.millis()
    }
}

impl oleaph::db::caller::Host for Host {
    async fn get(&mut self) -> oleaph::db::caller::Caller {
        use oleaph::db::caller::Caller as Told;
        match self.caller {
            Caller::Principal(principal) => Told::Principal(principal.as_bytes().to_vec()),
            Caller::Shard => Told::Shard,
            // No one, or a caller of a kind this host does not know: either
            // proved nothing.
            Caller::Anonymous | _ => Told::Anonymous,
        }
    }
}
