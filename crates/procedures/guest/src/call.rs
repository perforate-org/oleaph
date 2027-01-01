//! A call of a procedure, and what it may do with the maps.

pub(crate) mod caller;
mod logger;
pub(crate) mod word;

use std::marker::PhantomData;
use std::ops::{Deref, RangeBounds};
use std::time::Duration;

use oleaph_data::{Counter, Key, Map, Value};

use self::caller::Caller;
#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::clock;
use crate::__bindings::oleaph::db::{channels, outcalls};
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::clock;
use crate::area::place::{Answered, Placed};
use crate::area::search::{Hit, find};
use crate::error::{Error, Failed, Refusal};
#[cfg(feature = "gql")]
use crate::gql;
use crate::graph::{Graph, GraphMut};
use crate::outcall::{Message, Request, Timer};
use crate::said::Said;

/// The entries a range of a map reads: its keys and values, in the order
/// they were read in.
type Entries<M> = Vec<Entry<M>>;

/// A key of a map and the value it holds.
type Entry<M> = (<M as Placed>::Key, <M as Placed>::Value);

/// A call of a procedure: its name, the prefixes it declares, and its
/// arguments.
#[derive(Debug)]
pub struct Call {
    name: String,
    prefixes: Vec<Vec<u8>>,
    args: Vec<Vec<u8>>,
}

impl Call {
    #[doc(hidden)]
    #[must_use]
    pub fn __new(name: String, prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        logger::install();
        Self {
            name,
            prefixes,
            args,
        }
    }

    /// The procedure it calls.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The prefixes of the keys it may reach: a map's
    /// [`prefix`](oleaph_data::Map::prefix), for each map the caller lets it reach.
    #[must_use]
    pub fn prefixes(&self) -> &[Vec<u8>] {
        &self.prefixes
    }

    /// Its arguments.
    #[must_use]
    pub fn args(&self) -> &[Vec<u8>] {
        &self.args
    }

    /// Its argument at `index`, from zero.
    ///
    /// # Errors
    ///
    /// When it has no such argument.
    pub fn arg(&self, index: usize) -> Result<&[u8], Failed> {
        self.args
            .get(index)
            .map(Vec::as_slice)
            .ok_or_else(|| Failed::with(format!("no argument {index}")))
    }

    /// Its argument at `index` as text.
    ///
    /// # Errors
    ///
    /// When it has no such argument, or it is not UTF-8.
    pub fn text(&self, index: usize) -> Result<String, Failed> {
        String::from_utf8(self.arg(index)?.to_vec())
            .map_err(|_| Failed::with(format!("argument {index} is not text")))
    }

    /// Its argument at `index` as a value of `V`.
    ///
    /// # Errors
    ///
    /// When it has no such argument, or it is no value of `V`.
    pub fn value<V: Value>(&self, index: usize) -> Result<V, Failed> {
        Ok(V::from_bytes(self.arg(index)?.to_vec())?)
    }

    /// Reads the maps it reaches.
    #[must_use]
    pub const fn query(&self) -> Query<'_> {
        Query { _call: PhantomData }
    }

    /// Reads and writes the maps it reaches. A call that may not write
    /// is refused each write ([`Refusal::ReadOnly`]).
    pub const fn update(&mut self) -> Update<'_> {
        Update {
            query: Query { _call: PhantomData },
        }
    }
}

/// What an app's HTTP handler does as it answers a request.
///
/// It reads and writes the maps of its app as a procedure does, at the
/// moment the request runs. A `GET` or `HEAD` may only read, and is
/// refused each write ([`Refusal::ReadOnly`]).
#[must_use]
pub fn handling() -> Update<'static> {
    logger::install();
    Update {
        query: Query { _call: PhantomData },
    }
}

/// What a procedure that only reads does: what it reads is as of the
/// moment the call runs at, with what the call wrote before.
#[derive(Debug, Clone, Copy)]
pub struct Query<'call> {
    _call: PhantomData<&'call Call>,
}

impl Query<'_> {
    /// The value `key` of `map` holds, if it lives.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value is not of the map's.
    pub fn get<M: Placed>(&self, map: &M, key: &M::Key) -> Result<Option<M::Value>, Error> {
        let held = map
            .__place()
            .get(&map.__map().key(key))
            .map_err(Refusal::from)?;
        Ok(held.map(|kept| map.__read(&kept)).transpose()?)
    }

    /// The first `limit` entries of `map` in `bounds`, in key order.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or an entry is not of the map's
    /// types.
    pub fn range<M: Placed>(
        &self,
        map: &M,
        bounds: &impl RangeBounds<M::Key>,
        limit: u32,
    ) -> Result<Entries<M>, Error> {
        let Some(range) = map.__map().range(bounds) else {
            return Ok(Vec::new());
        };
        read(
            map,
            map.__place().entries(range.start(), range.end(), limit),
        )
    }

    /// The last `limit` entries of `map` in `bounds`, the last one first.
    ///
    /// # Errors
    ///
    /// As [`Self::range`].
    pub fn range_back<M: Placed>(
        &self,
        map: &M,
        bounds: &impl RangeBounds<M::Key>,
        limit: u32,
    ) -> Result<Entries<M>, Error> {
        let Some(range) = map.__map().range(bounds) else {
            return Ok(Vec::new());
        };
        read(
            map,
            map.__place()
                .entries_back(range.start(), range.end(), limit),
        )
    }

    /// The entry of `map` whose key is the first, if it has any.
    ///
    /// # Errors
    ///
    /// As [`Self::range`].
    pub fn first<M: Placed>(&self, map: &M) -> Result<Option<Entry<M>>, Error> {
        Ok(self.range(map, &.., 1)?.pop())
    }

    /// The entry of `map` whose key is the last, if it has any.
    ///
    /// # Errors
    ///
    /// As [`Self::range`].
    pub fn last<M: Placed>(&self, map: &M) -> Result<Option<Entry<M>>, Error> {
        Ok(self.range_back(map, &.., 1)?.pop())
    }

    /// The best passages for `query` of the values of `map` in `bounds`, at
    /// most `limit` and 100, best first and one of each value. What other
    /// keys hold, of the map or beside it, tells in nothing it answers.
    ///
    /// The index follows the map a moment behind: where what is no longer so
    /// must not show, get the keys it finds.
    ///
    /// # Errors
    ///
    /// [`Refusal::Unindexed`] when there is no index where the call runs: the
    /// space is not searchable, or was not a moment ago, or has Byzantine
    /// fault tolerant shards, or the call reaches for more than one shard.
    /// [`Refusal::Writing`] when the call may write. As [`Self::range`]
    /// besides.
    pub fn search<K: Key, V: Value>(
        &self,
        map: &Map<K, V>,
        query: &str,
        bounds: &impl RangeBounds<K>,
        limit: u32,
    ) -> Result<Vec<Hit<K>>, Error> {
        let Some(range) = map.range(bounds) else {
            return Ok(Vec::new());
        };
        find(map, query, (range.start(), range.end()), limit)
    }

    /// The space's graph, to read: with what the call changed before.
    #[must_use]
    pub const fn graph(&self) -> Graph<'_> {
        Graph::__new()
    }

    /// The answer to the GQL query `text`, whose parameters `$name` are the
    /// values of `parameters`: with what the call changed before.
    ///
    /// # Errors
    ///
    /// [`gql::Error`]: notably when it is a query that changes the graph, and
    /// [`Refusal::Crowded`] when more than 65,536 nodes have a label it
    /// looks for, or one it goes through has more edges.
    #[cfg(feature = "gql")]
    pub fn gql<K: Into<String>>(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = (K, gql::Value)>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::gql(text),
            gql::named(parameters),
        ))
    }

    /// The same in SQL, whose parameters `$1`, `$2`, … are `parameters` in
    /// order. Each label is a table: one of nodes has their properties as its
    /// columns, and one of edges what they join too.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    #[cfg(feature = "gql")]
    pub fn sql(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = gql::Value>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::sql(text),
            gql::numbered(parameters),
        ))
    }

    /// The answer to `statement`, as [`Query::gql`] gives it: what may be asked
    /// of the graph without a word of GQL, by the names that queries use.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    #[cfg(feature = "gql")]
    pub fn ask(&self, statement: &gql::Statement) -> Result<gql::Answer, gql::Error> {
        gql::read(statement)
    }

    /// The graph as whoever made the call may see it, by what `GRANT` gave
    /// them: the app itself sees all that the space grants it.
    #[cfg(feature = "gql")]
    #[must_use]
    pub const fn for_caller(&self) -> ForCaller<'_> {
        ForCaller {
            _call: PhantomData,
            ask: gql::read_for_caller,
        }
    }

    /// Queries whose answers the node keeps in memory for later calls, until
    /// something that they were made from changes.
    #[cfg(feature = "gql")]
    #[must_use]
    pub const fn cached(&self) -> Cached<'_> {
        Cached { _call: PhantomData }
    }

    /// The moment the call runs at, in milliseconds since the Unix epoch:
    /// the shard's, the same on every replica.
    #[must_use]
    pub fn now(&self) -> u64 {
        clock::now()
    }

    /// Who made the call, as the node that took it in was told: the same
    /// on every replica.
    #[must_use]
    pub fn caller(&self) -> Caller {
        Caller::current()
    }
}

/// Queries whose answers the node keeps in memory, for this call and others.
///
/// An answer is kept for its text and parameters, and is dropped with the first
/// change to anything that it was made from: it is never older than what
/// [`Query::gql`] answers. Answers are found in calls that only read. In one
/// that writes, and for a query that asks the time or for something random, the
/// query runs each time.
///
/// The app has to have [`procedures!`](crate::procedures), as the database has
/// it answer the query to be kept in an instance of its own.
#[cfg(feature = "gql")]
#[derive(Debug, Clone, Copy)]
pub struct Cached<'call> {
    _call: PhantomData<&'call Call>,
}

#[cfg(feature = "gql")]
impl Cached<'_> {
    /// The answer to the GQL query `text`, as [`Query::gql`] gives it.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    pub fn gql<K: Into<String>>(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = (K, gql::Value)>,
    ) -> Result<gql::Answer, gql::Error> {
        gql::read_kept(&gql::Text::gql(text), gql::named(parameters))
    }

    /// The same in SQL, as [`Query::sql`] has it.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    pub fn sql(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = gql::Value>,
    ) -> Result<gql::Answer, gql::Error> {
        gql::read_kept(&gql::Text::sql(text), gql::numbered(parameters))
    }
}

/// Queries of what whoever made the call may see of the graph.
///
/// They are answered as if there were nothing else: what is hidden is in no
/// count and on no path, and its names are as names that nobody wrote. One who
/// proved nothing sees what is granted to `PUBLIC`. All of the graph is seen
/// where the space never granted anything.
///
/// In an update they [change](Update::for_caller) what the caller was granted
/// to, and nothing where the space never granted anything.
#[cfg(feature = "gql")]
#[derive(Debug, Clone, Copy)]
pub struct ForCaller<'call> {
    _call: PhantomData<&'call Call>,
    ask: fn(&gql::Statement) -> Result<gql::Answer, gql::Error>,
}

#[cfg(feature = "gql")]
impl ForCaller<'_> {
    /// The answer to the GQL query `text`, as [`Query::gql`] or
    /// [`Update::gql`] gives it.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    pub fn gql<K: Into<String>>(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = (K, gql::Value)>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::gql(text),
            gql::named(parameters),
        ))
    }

    /// The same in SQL, as [`Query::sql`] has it.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    pub fn sql(
        &self,
        text: &str,
        parameters: impl IntoIterator<Item = gql::Value>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::sql(text),
            gql::numbered(parameters),
        ))
    }

    /// The answer to `statement`, as [`Query::ask`] gives it.
    ///
    /// # Errors
    ///
    /// As [`Query::gql`].
    pub fn ask(&self, statement: &gql::Statement) -> Result<gql::Answer, gql::Error> {
        (self.ask)(statement)
    }
}

/// What a procedure that writes does: its writes apply together when it
/// replies, and none of them when it fails.
#[derive(Debug)]
pub struct Update<'call> {
    query: Query<'call>,
}

impl<'call> Deref for Update<'call> {
    type Target = Query<'call>;

    fn deref(&self) -> &Self::Target {
        &self.query
    }
}

impl Update<'_> {
    /// The graph as whoever made the call may see and change it, by what
    /// `GRANT` gave them: the app itself sees and changes all that the
    /// space grants it.
    #[cfg(feature = "gql")]
    #[must_use]
    pub const fn for_caller(&mut self) -> ForCaller<'_> {
        ForCaller {
            _call: PhantomData,
            ask: gql::write_for_caller,
        }
    }

    /// Sets `key` of `map` to `value`, which lasts: the value it held.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn put<M: Placed>(
        &mut self,
        map: &M,
        key: &M::Key,
        value: &M::Value,
    ) -> Result<Option<M::Value>, Error> {
        let held = map
            .__place()
            .put(&map.__map().key(key), &map.__write(value)?)
            .map_err(Refusal::from)?;
        Ok(held.map(|kept| map.__read(&kept)).transpose()?)
    }

    /// Sets `key` of `map` to `value` for as long as `expires_in`, from the
    /// moment the call runs at ([`Query::now`]) on: the value it held. Then
    /// `key` holds nothing, and the database frees what it took: no app has
    /// to remove it. A later [`Update::put`] has it last, and an
    /// [`Update::add`] leaves it its end.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn put_expiring<M: Placed>(
        &mut self,
        map: &M,
        key: &M::Key,
        value: &M::Value,
        expires_in: Duration,
    ) -> Result<Option<M::Value>, Error> {
        let held = map
            .__place()
            .put_expiring(&map.__map().key(key), &map.__write(value)?, expires_in)
            .map_err(Refusal::from)?;
        Ok(held.map(|kept| map.__read(&kept)).transpose()?)
    }

    /// Removes `key` of `map`: the value it held.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn remove<M: Placed>(&mut self, map: &M, key: &M::Key) -> Result<Option<M::Value>, Error> {
        let held = map
            .__place()
            .take(&map.__map().key(key))
            .map_err(Refusal::from)?;
        Ok(held.map(|kept| map.__read(&kept)).transpose()?)
    }

    /// Removes the entry of `map` whose key is the first: what it was, if
    /// there was any.
    ///
    /// # Errors
    ///
    /// As [`Query::range`].
    pub fn pop_first<M: Placed>(&mut self, map: &M) -> Result<Option<Entry<M>>, Error> {
        let first = self.first(map)?;
        self.popped(map, first)
    }

    /// Removes the entry of `map` whose key is the last: what it was, if
    /// there was any.
    ///
    /// # Errors
    ///
    /// As [`Query::range`].
    pub fn pop_last<M: Placed>(&mut self, map: &M) -> Result<Option<Entry<M>>, Error> {
        let last = self.last(map)?;
        self.popped(map, last)
    }

    /// `entry` of `map`, once it is removed.
    fn popped<M: Placed>(
        &mut self,
        map: &M,
        entry: Option<Entry<M>>,
    ) -> Result<Option<Entry<M>>, Error> {
        if let Some((key, _)) = &entry {
            let _held = self.remove(map, key)?;
        }
        Ok(entry)
    }

    /// Removes the first `limit` entries of `map` in `bounds`: how many
    /// there were. Fewer than `limit` when it removed them all, so an app
    /// clears what is large in several calls.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn remove_range<M: Placed>(
        &mut self,
        map: &M,
        bounds: &impl RangeBounds<M::Key>,
        limit: u32,
    ) -> Result<u32, Error> {
        let Some(range) = map.__map().range(bounds) else {
            return Ok(0);
        };
        let removed = map.__place().remove_entries(&range, limit);
        Ok(removed.map_err(Refusal::from)?)
    }

    /// Adds `by` to the counter `key` of `map`, none being zero: the sum.
    ///
    /// # Errors
    ///
    /// When the database refuses it: the key holds no integer, or the sum
    /// would overflow. A map that a [`change`](oleaph_data::Map::change) made
    /// is not added to.
    pub fn add<M>(&mut self, map: &M, key: &M::Key, by: i64) -> Result<i64, Error>
    where
        M: Placed,
        M::Value: Counter,
    {
        if map.__map().is_changed() {
            // The host adds to an integer that says no format.
            return Err(Refusal::NotAnInteger.into());
        }
        Ok(map
            .__place()
            .add(&map.__map().key(key), by)
            .map_err(Refusal::from)?)
    }

    /// The answer to the GQL query `text`, as [`Query::gql`] gives it: one
    /// that may change the graph. The next query sees what it changed, and it
    /// applies with the call's other writes. One that fails changes nothing.
    ///
    /// # Errors
    ///
    /// [`gql::Error`], as [`Query::gql`], notably with [`gql::Fault::Taken`]
    /// when it gives a node or an edge a value that only one may have, and
    /// another has.
    #[cfg(feature = "gql")]
    pub fn gql<K: Into<String>>(
        &mut self,
        text: &str,
        parameters: impl IntoIterator<Item = (K, gql::Value)>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::gql(text),
            gql::named(parameters),
        ))
    }

    /// The same in SQL, as [`Query::sql`] has it: a statement that may change
    /// the graph, as [`Update::gql`]'s may.
    ///
    /// # Errors
    ///
    /// As [`Update::gql`].
    #[cfg(feature = "gql")]
    pub fn sql(
        &mut self,
        text: &str,
        parameters: impl IntoIterator<Item = gql::Value>,
    ) -> Result<gql::Answer, gql::Error> {
        self.ask(&gql::Statement::new(
            gql::Text::sql(text),
            gql::numbered(parameters),
        ))
    }

    /// The answer to `statement`, as [`Update::gql`] gives it: what may be asked
    /// of the graph without a word of GQL, by the names that queries use.
    ///
    /// # Errors
    ///
    /// As [`Update::gql`], and [`gql::Error::Missing`] when it was to change a node that is
    /// not there.
    #[cfg(feature = "gql")]
    pub fn ask(&mut self, statement: &gql::Statement) -> Result<gql::Answer, gql::Error> {
        gql::write(statement)
    }

    /// The space's graph, to read and to change.
    pub const fn graph(&mut self) -> GraphMut<'_> {
        GraphMut::__new()
    }

    /// Asks for `request` once the call's writes apply: its answer comes
    /// later, as a call of the procedure it names. A server may get it
    /// more than once, with the same `Idempotency-Key`.
    ///
    /// # Errors
    ///
    /// When the call may not write.
    pub fn call_out(&mut self, request: Request) -> Result<(), Error> {
        outcalls::send(&request.into_inner()).map_err(|_read_only| Refusal::ReadOnly)?;
        Ok(())
    }

    /// Sends `message` once the call's writes apply: the procedure it
    /// calls runs once, if the message reaches it within the hour, and
    /// its reply comes later, as a call of the handler it names.
    ///
    /// # Errors
    ///
    /// When the call may not write, or the message names no app that may
    /// be.
    pub fn send_message(&mut self, message: Message) -> Result<(), Error> {
        outcalls::send_message(&message.into_inner()).map_err(|unsent| match unsent {
            outcalls::Unsent::ReadOnly => Refusal::ReadOnly,
            outcalls::Unsent::Misnamed => Refusal::Misnamed,
        })?;
        Ok(())
    }

    /// Asks for `request`, whose URL is a path, of the program of `daemon`,
    /// of the same space, once the call's writes apply. The program gets it
    /// also when it runs only later, up to four days or `within` a shorter
    /// time, and its answer comes as a call of the handler, unless that has
    /// an empty name. What it stores in the space as it handles the request,
    /// it stores once, however often it starts over.
    ///
    /// # Errors
    ///
    /// When the call may not write, no daemon may have that name, or the
    /// request takes more than 128 KiB.
    pub fn call_daemon(
        &mut self,
        daemon: &str,
        request: Request,
        within: Option<Duration>,
    ) -> Result<(), Error> {
        let within = within.map(|life| u64::try_from(life.as_millis()).unwrap_or(u64::MAX));
        let asked = outcalls::call_daemon(daemon, &request.into_inner(), within);
        asked.map_err(|unasked| match unasked {
            outcalls::Unasked::ReadOnly => Refusal::ReadOnly,
            outcalls::Unasked::Misnamed => Refusal::Misnamed,
            outcalls::Unasked::TooLarge => Refusal::TooLarge,
        })?;
        Ok(())
    }

    /// Sets `timer` once the call's writes apply: its handler runs once,
    /// after the shard's clock reaches its moment. A timer that should
    /// come again sets the next one when it runs.
    ///
    /// # Errors
    ///
    /// When the call may not write.
    pub fn schedule(&mut self, timer: Timer) -> Result<(), Error> {
        outcalls::schedule(&timer.into_inner()).map_err(|_read_only| Refusal::ReadOnly)?;
        Ok(())
    }

    /// Publishes `said` on the app's `channel` once the call's writes
    /// apply: each `WebSocket` of the app that listens on it then, on
    /// every node, gets it, at most once. What must not be lost is
    /// written too, and read again.
    ///
    /// # Errors
    ///
    /// When the call may not write.
    pub fn publish(&mut self, channel: &str, said: impl Into<Said>) -> Result<(), Error> {
        channels::publish(channel, &said.into().into_inner())
            .map_err(|_read_only| Refusal::ReadOnly)?;
        Ok(())
    }
}

/// What the host `answered` of the entries of `map`, typed.
fn read<M: Placed>(
    map: &M,
    answered: Answered<Vec<(Vec<u8>, Vec<u8>)>>,
) -> Result<Entries<M>, Error> {
    let entries = answered.map_err(Refusal::from)?;
    entries
        .into_iter()
        .map(|(key, value)| Ok((map.__map().read_key(&key)?, map.__read(&value)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Call;
    use crate::error::{Error, Failed, Refusal};

    fn call() -> Call {
        Call::__new(
            "spend".to_owned(),
            vec![b"p".to_vec()],
            vec![b"alice".to_vec(), b"10".to_vec(), vec![0xFF]],
        )
    }

    #[test]
    fn a_call_gives_its_name_prefixes_and_arguments() {
        let call = call();
        assert_eq!(call.name(), "spend");
        assert_eq!(call.prefixes(), [b"p".to_vec()]);
        assert_eq!(call.args().len(), 3);
        assert_eq!(call.arg(1), Ok(b"10".as_slice()));
        assert_eq!(call.text(0), Ok("alice".to_owned()));
        assert_eq!(call.value::<i64>(1), Ok(10));
        assert_eq!(
            call.arg(3).map_err(Failed::into_bytes),
            Err(b"no argument 3".to_vec())
        );
        assert_eq!(
            call.text(2).map_err(Failed::into_bytes),
            Err(b"argument 2 is not text".to_vec())
        );
        assert!(call.value::<i64>(0).is_err(), "no integer");
    }

    #[test]
    fn a_failure_says_why() {
        assert_eq!(Failed::with("no").into_bytes(), b"no");
        assert_eq!(
            Failed::from(Refusal::ReadOnly).into_bytes(),
            b"refused: the call may not write"
        );
        assert_eq!(
            Failed::from(oleaph_data::Malformed::Integer).into_bytes(),
            Error::Malformed(oleaph_data::Malformed::Integer)
                .to_string()
                .into_bytes()
        );
    }

    #[test]
    fn each_refusal_of_the_host_is_its_own() {
        use crate::__bindings::oleaph::db::keys;
        let pairs = [
            (keys::Refusal::Undeclared, Refusal::Undeclared),
            (keys::Refusal::ReadOnly, Refusal::ReadOnly),
            (keys::Refusal::NotAnInteger, Refusal::NotAnInteger),
            (keys::Refusal::Overflow, Refusal::Overflow),
        ];
        for (host, own) in pairs {
            assert_eq!(Refusal::from(host), own);
        }
    }
}
