//! What a store holds for a call, and the host side of the `oleaph:db`
//! world.

pub(crate) mod dice;
mod edit;
mod engine;
mod graph;
mod heap;
mod objects;
mod packed;
pub(crate) mod printed;
mod reach;
pub(crate) mod results;
mod serve;
pub(crate) mod standing;
mod words;

use std::sync::Arc;
use std::time::Duration;

use oleaph_data::Format;
use oleaph_storage::{Body, Caller, Deadline, Ends, Level, Order};
use wasmtime::ResourceLimiter;
use wasmtime::component::{Instance, Linker};
use wasmtime::{StoreContextMut, Trap};

use crate::mailbox::Mailbox;
use heap::Held;
use objects::Objects;
use printed::{Printed, Printer, Stream};
use results::{App, Work};
use serve::{Naming, Within};
use standing::{Own, Standing};

wasmtime::component::bindgen!({
    path: "wit",
    world: "procedures",
    imports: {
        "oleaph:db/keys.entries-packed": async | trappable,
        "oleaph:db/keys.get-packed": async | trappable,
        "oleaph:db/keys.put-packed": async | trappable,
        "oleaph:db/shared.entries-packed": async | trappable,
        "oleaph:db/shared.get-packed": async | trappable,
        "oleaph:db/shared.put-packed": async | trappable,
        "oleaph:db/log.print": trappable,
        default: async,
    },
    exports: { default: async },
});

pub(crate) use oleaph::db::channels::{Message as Said, Refusal as Unpublished};
use oleaph::db::keys::Order as Sorted;
pub(crate) use oleaph::db::keys::Refusal;
use oleaph::db::log::Level as Told;
use oleaph::db::objects::{Fault, Object, Upload, Voucher, When};
pub(crate) use oleaph::db::outcalls::{
    Message, Method as Asked, Refusal as Unsent, Request, Timer, Unasked, Unsent as Untold,
};
pub(crate) use oleaph::db::search::{Hit as Found, Refusal as Unfound};

/// Where a call finds the log.
const LOG: &str = "oleaph:db/log@0.1.0";

/// What a store holds while a call runs.
pub(crate) struct Host {
    mailbox: Mailbox,
    now: Deadline,
    caller: Caller,
    held: Held,
    /// The format that the call's app writes its data in.
    writing: Format,
    /// The engine the call's app carries, once the call asked it.
    engine: Option<Instance>,
    /// How often an engine had something drawn.
    draws: u64,
    /// Where what the call prints and says goes.
    printed: Printed,
    /// The fuel that is left for the work on results, all together.
    spare: u64,
    /// The fuel that the work on results has burned for it, all together.
    lent: u64,
    /// The call's app, which works out its results.
    app: Option<Arc<dyn App<Self>>>,
    /// How many results it works out, one within another.
    within: u8,
    role: Role,
    standing: Standing,
}

/// What the program that a store runs is to come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// What the call comes to.
    Call,
    /// A result that may be kept for other calls: it changes nothing.
    Result,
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
    /// made it, and the body that it runs, which says how much memory it may
    /// hold.
    pub(crate) fn new(
        mailbox: Mailbox,
        (now, caller): (Deadline, Caller),
        body: &Body<'_>,
    ) -> Self {
        let standing = Standing::default();
        Self {
            mailbox,
            now,
            caller,
            held: Held::within(body.heap(), standing.clone()),
            writing: body.writing(),
            engine: None,
            draws: 0,
            printed: Printed::default(),
            spare: body.fuel().get(),
            lent: 0,
            app: None,
            within: 0,
            role: Role::Call,
            standing,
        }
    }

    /// The same, of a call of `app`.
    pub(crate) fn of(self, app: Arc<dyn App<Self>>) -> Self {
        Self {
            app: Some(app),
            ..self
        }
    }

    /// What a store holds that works out a result apart from the call's own
    /// store, but with the call's session, which it only reads, at its moment,
    /// and in what memory the call has left.
    pub(crate) fn apart(&self) -> Self {
        let standing = Standing::default();
        Self {
            mailbox: self.mailbox.reading(),
            now: self.now,
            caller: self.caller.clone(),
            held: self.held.beside(standing.clone()),
            writing: self.writing,
            engine: None,
            draws: 0,
            printed: self.printed.clone(),
            spare: self.spare,
            lent: 0,
            app: self.app.clone(),
            within: self.within.saturating_add(1),
            role: Role::Result,
            standing,
        }
    }

    /// Works on a result from now on, in the call's own store.
    pub(crate) const fn begin_result(&mut self) {
        self.role = Role::Result;
    }

    /// Goes on with the call.
    pub(crate) const fn end_result(&mut self) {
        self.role = Role::Call;
    }

    /// For how long what it comes to is right.
    pub(crate) const fn standing(&self) -> &Standing {
        &self.standing
    }

    /// The work that was done in its store, which burned `burned`, and that on the
    /// results that it asked for.
    pub(crate) fn did(&self, burned: u64) -> Work {
        Work::new(self.standing.now(), burned.saturating_add(self.lent))
    }

    /// Goes on with what `work` in another store `answered`, on fuel that was to
    /// spare: what is worked out here stands no longer than that, and a failure
    /// can be for what the call had left.
    pub(crate) fn uses<T, E>(&mut self, work: &Work, answered: &Result<T, E>) {
        self.spends(work);
        self.standing.holds(work.stands());
        if answered.is_err() {
            self.standing.is_fleeting();
        }
    }

    /// Goes on after `work` in another store, on fuel that was to spare, of which
    /// nothing here is made.
    pub(crate) const fn spends(&mut self, work: &Work) {
        self.spare = self.spare.saturating_sub(work.burned());
        self.lent = self.lent.saturating_add(work.burned());
    }

    /// The call's app.
    fn app(&self) -> Option<Arc<dyn App<Self>>> {
        self.app.clone()
    }

    /// How many results it works out, one within another.
    pub(crate) const fn within(&self) -> u8 {
        self.within
    }

    /// The fuel that is left for the work on results.
    pub(crate) const fn spare(&self) -> u64 {
        self.spare
    }

    /// Refuses a change where a result is worked out: whoever finds it would
    /// not make the change.
    const fn may_change(&self) -> Result<(), oleaph::db::graph::Refusal> {
        match self.role {
            Role::Call => Ok(()),
            Role::Result => Err(oleaph::db::graph::Refusal::ReadOnly),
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

    /// Where what the call prints and says goes.
    pub(crate) const fn printed(&self) -> &Printed {
        &self.printed
    }

    /// Where what the call prints on `stream` goes.
    pub(crate) fn prints(&self, stream: Stream) -> Printer {
        self.printed.on(stream)
    }

    /// Where its host calls leave what they ask of the session.
    pub(crate) const fn mailbox(&self) -> &Mailbox {
        &self.mailbox
    }

    /// The catalog of objects as the call's app reaches it.
    async fn objects(&self) -> Result<Objects, Fault> {
        // It judges by the time what is still there.
        self.standing.asked(Own::Files);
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

    async fn entries_packed_as(
        &self,
        naming: Naming,
        order: Sorted,
        within: Within,
    ) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        let entries = self.entries_as(naming, order.into(), within).await;
        match entries {
            Ok(entries) => Ok(Ok(packed::entries(&entries)?)),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    async fn get_packed_as(
        &self,
        naming: Naming,
        keys: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        let keys = packed::read_keys(&keys)?;
        let values = self
            .mailbox
            .ask(move |session, call| serve::get_many(session, call, naming, &keys))
            .await;
        match values {
            Ok(values) => Ok(Ok(packed::values(&values)?)),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    async fn put_packed_as(
        &self,
        naming: Naming,
        entries: Vec<u8>,
        expires_in: Option<u64>,
    ) -> wasmtime::Result<Result<(), Refusal>> {
        let entries = packed::read_entries(&entries)?;
        let ends = expires_in.map_or(Ends::Never, lent);
        Ok(self
            .mailbox
            .ask(move |session, call| serve::put_many(session, call, naming, (entries, ends)))
            .await)
    }
}

/// The end of what lives `millis` milliseconds from the call's moment on.
const fn lent(millis: u64) -> Ends {
    Ends::After(Duration::from_millis(millis))
}

impl From<Sorted> for Order {
    fn from(order: Sorted) -> Self {
        match order {
            Sorted::Ascending => Self::Ascending,
            Sorted::Descending => Self::Descending,
        }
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
        let ends = lent(expires_in);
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

    async fn entries_packed(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
        order: Sorted,
    ) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        let within = Within::new(start, end, limit);
        self.entries_packed_as(Naming::Own, order, within).await
    }

    async fn get_packed(&mut self, keys: Vec<u8>) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        self.get_packed_as(Naming::Own, keys).await
    }

    async fn put_packed(
        &mut self,
        entries: Vec<u8>,
        expires_in: Option<u64>,
    ) -> wasmtime::Result<Result<(), Refusal>> {
        self.put_packed_as(Naming::Own, entries, expires_in).await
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
        let ends = lent(expires_in);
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

    async fn entries_packed(
        &mut self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: u32,
        order: Sorted,
    ) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        let within = Within::new(start, end, limit);
        self.entries_packed_as(Naming::Shared, order, within).await
    }

    async fn get_packed(&mut self, keys: Vec<u8>) -> wasmtime::Result<Result<Vec<u8>, Refusal>> {
        self.get_packed_as(Naming::Shared, keys).await
    }

    async fn put_packed(
        &mut self,
        entries: Vec<u8>,
        expires_in: Option<u64>,
    ) -> wasmtime::Result<Result<(), Refusal>> {
        self.put_packed_as(Naming::Shared, entries, expires_in)
            .await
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
        // Nobody notes what the index was read for.
        self.standing.asked(Own::Search);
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

    async fn call_daemon(
        &mut self,
        daemon: String,
        request: Request,
        within: Option<u64>,
    ) -> Result<(), Unasked> {
        self.mailbox
            .ask(move |session, call| Ok(serve::ask(session, call, (&daemon, request), within)))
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

impl oleaph::db::log::Host for Host {
    fn print(&mut self, level: Told, text: String) -> wasmtime::Result<()> {
        self.printed.say(level.into(), &text);
        Ok(())
    }
}

/// Has what a call says to the log through `linker`, which has the imports of
/// the world, cost it a unit of fuel for each byte: the host reads it, which
/// costs the call nothing otherwise.
pub(crate) fn charge_log<T: Hosting>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    let _shadowing = linker.allow_shadowing(true);
    linker.instance(LOG)?.func_wrap("print", say::<T>)?;
    let _defined = linker.allow_shadowing(false);
    Ok(())
}

/// Has the call of `store` pay a unit of fuel for each byte of `moved`.
pub(crate) fn pay<T>(
    store: &mut StoreContextMut<'_, T>,
    moved: impl AsRef<[u8]>,
) -> wasmtime::Result<()> {
    let cost = u64::try_from(moved.as_ref().len()).unwrap_or(u64::MAX);
    let left = store.get_fuel()?.checked_sub(cost);
    store.set_fuel(left.unwrap_or_default())?;
    if left.is_none() {
        return Err(Trap::OutOfFuel.into());
    }
    Ok(())
}

/// Says `text` to the log, once the call paid for it.
fn say<T: Hosting>(
    mut store: StoreContextMut<'_, T>,
    (level, text): (Told, String),
) -> wasmtime::Result<()> {
    pay(&mut store, &text)?;
    oleaph::db::log::Host::print(store.data_mut().host(), level, text)
}

impl From<Told> for Level {
    fn from(level: Told) -> Self {
        match level {
            Told::Debug => Self::Debug,
            Told::Info => Self::Info,
            Told::Warn => Self::Warn,
            Told::Error => Self::Error,
        }
    }
}

impl oleaph::db::clock::Host for Host {
    async fn now(&mut self) -> u64 {
        self.standing.asked(Own::Time);
        self.now.millis()
    }
}

impl oleaph::db::formats::Host for Host {
    async fn writing(&mut self) -> Option<u32> {
        Some(self.writing.get())
    }
}

impl oleaph::db::caller::Host for Host {
    async fn get(&mut self) -> oleaph::db::caller::Caller {
        use oleaph::db::caller::Caller as Told;
        self.standing.asked(Own::Caller);
        match &self.caller {
            Caller::Principal(principal) => Told::Principal(principal.as_bytes().to_vec()),
            Caller::Shard => Told::Shard,
            // No one, a daemon, of which another function tells, or a caller
            // of a kind this host does not know: none proved who they are.
            Caller::Anonymous | Caller::Daemon(_) | _ => Told::Anonymous,
        }
    }

    async fn daemon(&mut self) -> Option<String> {
        self.standing.asked(Own::Caller);
        if let Caller::Daemon(name) = &self.caller {
            Some(name.to_string())
        } else {
            None
        }
    }
}
