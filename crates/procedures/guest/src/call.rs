//! A call of a procedure, and what it may do with the maps.

use std::ops::{Deref, RangeBounds};

use oleaph_data::{Counter, Key, Map, Value};

use crate::__bindings::oleaph::db::{clock, keys, outcalls};
use crate::error::{Error, Failed, Refusal};
use crate::outcall::Request;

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
    pub const fn __new(name: String, prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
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
    /// [`prefix`](Map::prefix), for each map the caller lets it reach.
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
        Query { _call: self }
    }

    /// Reads and writes the maps it reaches. A call that may not write
    /// is refused each write ([`Refusal::ReadOnly`]).
    pub const fn update(&mut self) -> Update<'_> {
        Update {
            query: Query { _call: self },
        }
    }
}

/// What a procedure that only reads does: what it reads is as of the
/// moment the call runs at, with what the call wrote before.
#[derive(Debug, Clone, Copy)]
pub struct Query<'call> {
    _call: &'call Call,
}

impl Query<'_> {
    /// The value `key` of `map` holds, if it lives.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value is not a `V`.
    pub fn get<K: Key, V: Value>(&self, map: &Map<K, V>, key: &K) -> Result<Option<V>, Error> {
        let held = keys::get(&map.key(key)).map_err(Refusal::from)?;
        Ok(held.map(V::from_bytes).transpose()?)
    }

    /// The first `limit` entries of `map` in `bounds`, in key order.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or an entry is not of the map's
    /// types.
    pub fn range<K: Key, V: Value>(
        &self,
        map: &Map<K, V>,
        bounds: &impl RangeBounds<K>,
        limit: u32,
    ) -> Result<Vec<(K, V)>, Error> {
        let Some(range) = map.range(bounds) else {
            return Ok(Vec::new());
        };
        let entries = keys::entries(range.start(), range.end(), limit).map_err(Refusal::from)?;
        entries
            .into_iter()
            .map(|(key, value)| Ok((map.read_key(&key)?, V::from_bytes(value)?)))
            .collect()
    }

    /// The moment the call runs at, in milliseconds since the Unix epoch:
    /// the shard's, the same on every replica.
    #[must_use]
    pub fn now(&self) -> u64 {
        clock::now()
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
    /// Sets `key` of `map` to `value`: the value it held.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn put<K: Key, V: Value>(
        &mut self,
        map: &Map<K, V>,
        key: &K,
        value: &V,
    ) -> Result<Option<V>, Error> {
        let held = keys::put(&map.key(key), &value.to_bytes()).map_err(Refusal::from)?;
        Ok(held.map(V::from_bytes).transpose()?)
    }

    /// Removes `key` of `map`: the value it held.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn remove<K: Key, V: Value>(
        &mut self,
        map: &Map<K, V>,
        key: &K,
    ) -> Result<Option<V>, Error> {
        let held = keys::take(&map.key(key)).map_err(Refusal::from)?;
        Ok(held.map(V::from_bytes).transpose()?)
    }

    /// Adds `by` to the counter `key` of `map`, none being zero: the sum.
    ///
    /// # Errors
    ///
    /// When the database refuses it: the key holds no integer, or the sum
    /// would overflow.
    pub fn add<K: Key, V: Counter>(
        &mut self,
        map: &Map<K, V>,
        key: &K,
        by: i64,
    ) -> Result<i64, Error> {
        Ok(keys::add(&map.key(key), by).map_err(Refusal::from)?)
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
