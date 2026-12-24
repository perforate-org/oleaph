//! [`Lease`] on a key of a shard.

use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lenticel_core::{Held, Holder, Lease, LeaseError};
use oleaph_client::{Error, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Abort, Answer, Ends, Failure, Lives, Op, Renew, Script, When};
use tokio::runtime::Handle;

use crate::guard::only_if;
use crate::names::{Names, Single, WorkerName};
use crate::reached::Reached;

/// Which runner runs a worker for now, among all that reach the cluster.
///
/// A key holds the number of the holder and lives for the term, by the clock
/// of its shard. To ask while another holds it only reads.
#[derive(Debug)]
pub struct OleaphLease<S> {
    reached: Reached<S>,
    tenant: Tenant,
}

impl<S: Shards + Send + 'static> OleaphLease<S> {
    /// The lease of `worker` in `namespace`, reached as
    /// [`OleaphPlot::new`](crate::OleaphPlot::new) says.
    #[must_use]
    pub fn new(
        shards: Arc<S>,
        namespace: NamespaceId,
        worker: &WorkerName,
        runtime: Handle,
    ) -> Self {
        Self {
            reached: Reached::new(shards, namespace, runtime),
            tenant: Tenant::new(Names::of(worker).single(Single::Lease)),
        }
    }

    /// The runner that asks for this lease.
    pub(crate) const fn tenant(&self) -> &Tenant {
        &self.tenant
    }

    /// Writes `number` for as long as `ends` says if nobody holds the lease:
    /// what the holder is otherwise.
    fn take(&self, number: Vec<u8>, ends: Ends) -> Result<Option<Vec<u8>>, LeaseError> {
        let script = Script::new().then(Op::Put {
            key: self.tenant.key.clone(),
            value: number,
            when: When::Absent,
            lives: Lives::Ending(ends),
        });
        match self
            .reached
            .run(script)
            .map_err(|error| failed(&error))?
            .as_slice()
        {
            [Answer::Value(holder)] => Ok(holder.clone()),
            other => Err(LeaseError::new(format!("unexpected: {other:?}"))),
        }
    }

    /// Runs `op` only if `holder` has the lease then: whether it had.
    fn if_held(&self, holder: Holder, op: Op) -> Result<Had, LeaseError> {
        let guard = only_if(self.tenant.key.clone(), holder.get().get())
            .ok_or_else(|| LeaseError::new("the holder's number is too large"))?;
        match self.reached.run(Script::new().then(guard).then(op)) {
            Ok(_) => Ok(Had::Lease),
            Err(Error::Refused(Abort::Failed(Failure::OutOfBounds(_)))) => Ok(Had::Nothing),
            Err(error) => Err(failed(&error)),
        }
    }
}

/// The runner that asks for a lease, known to its Plot too.
#[derive(Debug, Clone)]
pub(crate) struct Tenant {
    key: Vec<u8>,
    /// The number it last asked with, or zero, which no holder has.
    number: Arc<AtomicU64>,
}

impl Tenant {
    fn new(key: Vec<u8>) -> Self {
        Self {
            key,
            number: Arc::default(),
        }
    }

    fn is(&self, holder: Holder) {
        self.number.store(holder.get().get(), Ordering::Relaxed);
    }

    /// Fails the script it is in unless this runner has the lease as it
    /// applies, or `None` if it never asked for the lease.
    pub(crate) fn has_lease(&self) -> Option<Op> {
        let number = NonZeroU64::new(self.number.load(Ordering::Relaxed))?;
        only_if(self.key.clone(), number.get())
    }
}

/// What a holder had as a script applied.
enum Had {
    Lease,
    Nothing,
}

impl<S: Shards + Send + 'static> Lease for OleaphLease<S> {
    fn hold(&mut self, holder: Holder, term: Duration) -> Result<Held, LeaseError> {
        self.tenant.is(holder);
        let millis =
            u64::try_from(term.as_millis()).map_err(|_| LeaseError::new("the term is too long"))?;
        let ends = Ends::After(millis);
        let number = holder.get().to_string().into_bytes();
        let read = self.reached.get(self.tenant.key.clone());
        let before = match read.map_err(|error| failed(&error))? {
            None => self.take(number.clone(), ends)?,
            held @ Some(_) => held,
        };
        match before {
            None => return Ok(Held::ByCaller),
            Some(other) if other != number => return Ok(Held::ByAnother),
            Some(_) => {}
        }
        let renewed = Op::Expire {
            key: self.tenant.key.clone(),
            ends,
            when: Renew::Always,
        };
        match self.if_held(holder, renewed)? {
            Had::Lease => Ok(Held::ByCaller),
            Had::Nothing => Err(LeaseError::new("the term ended as it was renewed")),
        }
    }

    fn release(&mut self, holder: Holder) -> Result<(), LeaseError> {
        let freed = Op::Take {
            key: self.tenant.key.clone(),
        };
        self.if_held(holder, freed).map(drop)
    }
}

fn failed(error: &Error) -> LeaseError {
    LeaseError::new(error.to_string())
}
