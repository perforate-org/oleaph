//! Finding the table, and having its log kept.

use std::time::Duration;

use tokio::sync::watch;
use tokio::time::sleep;

use crate::record::{Phase, Place, Record, Then};
use crate::seen::snapshot::Snapshot;
use crate::sink::Sink;
use crate::source::Source;
use crate::status::Status;
use crate::table::{Found, Table};
use crate::trouble::Trouble;
use crate::wire::log::Lsn;
use crate::wire::{Connection, Following};

/// How often to ask again for a slot that is in use, and the pause before.
/// Whoever had it may be gone, and the database not know yet: it does within
/// moments, unless the machine of that one went silent.
const HELD: (u32, Duration) = (50, Duration::from_millis(100));

/// A table whose log comes.
pub(super) struct Opened {
    pub asking: Connection,
    pub log: Following,
    pub table: Table,
    pub record: Record,
    pub snapshot: Snapshot,
}

/// Opens the table of `source`, going on from the record of `sink` if it
/// still holds. It waits a little for whoever has the slot to leave it.
pub(super) async fn open<S: Sink>(
    source: &Source,
    sink: &S,
    status: &watch::Sender<Status>,
) -> Result<Opened, Trouble> {
    let (times, pause) = HELD;
    for _ in 0..times {
        let opened = open_now(source, sink, status).await;
        let Err(Trouble::Held(_)) = opened else {
            return opened;
        };
        sleep(pause).await;
    }
    open_now(source, sink, status).await
}

async fn open_now<S: Sink>(
    source: &Source,
    sink: &S,
    status: &watch::Sender<Status>,
) -> Result<Opened, Trouble> {
    let mut asking = Connection::asking(source.address()).await?;
    let mut log = Following::open(source.address()).await?;
    let found = Found::find(&mut asking, source.table()).await?;
    let place = place(&mut log, &found).await?;
    let advice = advice(&mut asking).await?;
    let known = sink.load().await.map_err(Trouble::Shelf)?;
    let known: Option<Record> = known
        .map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(|error| Trouble::Shelf(error.to_string()))?;
    let left = known
        .as_ref()
        .filter(|known| !known.place.is_beside(&place))
        .map(|known| {
            let removal = known.removal();
            format!("the database that was followed before still keeps its log for this: {removal}")
        });
    status.send_modify(|status| status.advice = left.or(advice));
    let key = found.key(&mut asking).await?;
    let mut record = match known {
        None => begin(source, sink, place, key).await?,
        Some(known) => go_on(source, sink, &mut asking, (known, place, key)).await?,
    };
    if matches!(record.phase, Phase::Opening(_)) {
        make(&mut asking, &found, &record).await?;
    }
    let view = source.view();
    let table = found.shown_by(&mut asking, record.publication(), view);
    let table = table.await?;
    let making = table.making();
    if let Phase::Opening(then) = record.phase {
        record.phase = Phase::Copying { after: None, then };
    } else if record.making != making {
        record.phase = Phase::Copying {
            after: None,
            then: Then::Sweep,
        };
    }
    record.making = making;
    let done = done(&mut asking, &record).await?;
    let log = Following::start(log, &record.slot, record.publication(), done).await?;
    keep(sink, &record).await?;
    let (snapshot, _) = now(&mut asking).await?;
    Ok(Opened {
        asking,
        log,
        table,
        record,
        snapshot,
    })
}

/// Has `sink` keep `record`.
pub(super) async fn keep<S: Sink>(sink: &S, record: &Record) -> Result<(), Trouble> {
    let text = serde_json::to_string(record);
    let text = text.map_err(|error| Trouble::Shelf(error.to_string()))?;
    sink.save(text).await.map_err(Trouble::Shelf)
}

/// Which transactions are seen now, and where the log ends.
pub(super) async fn now(asking: &mut Connection) -> Result<(Snapshot, Lsn), Trouble> {
    let rows = asking
        .rows("SELECT pg_catalog.pg_current_snapshot(), pg_catalog.pg_current_wal_lsn()")
        .await?;
    let read = |row: &Vec<Option<String>>| {
        let [snapshot, end] = row.as_slice() else {
            return None;
        };
        let end = end.as_ref()?.parse().ok()?;
        Some((snapshot.as_ref()?.parse().ok()?, end))
    };
    rows.first()
        .and_then(read)
        .ok_or(Trouble::Unexpected("no snapshot"))
}

/// Up to where the slot of `record` was told that nothing is needed again.
async fn done(asking: &mut Connection, record: &Record) -> Result<Lsn, Trouble> {
    let rows = asking
        .rows(&format!(
            "SELECT confirmed_flush_lsn FROM pg_catalog.pg_replication_slots \
             WHERE slot_name = '{}'",
            record.slot
        ))
        .await?;
    let done = rows.into_iter().flatten().flatten().next();
    done.and_then(|done| done.parse().ok())
        .ok_or(Trouble::Unexpected("no slot"))
}

/// Where `found` is, as the connection `log` tells.
async fn place(log: &mut Connection, found: &Found) -> Result<Place, Trouble> {
    let row = log.rows("IDENTIFY_SYSTEM").await?.into_iter().next();
    let row = row.and_then(|row| <[_; 4]>::try_from(row).ok());
    let Some([Some(system), Some(timeline), _, Some(database)]) = row else {
        return Err(Trouble::Unexpected("no name of its own"));
    };
    Ok(Place {
        system,
        timeline,
        database,
        table: found.id(),
    })
}

/// What the owner of the database better knows.
async fn advice(asking: &mut Connection) -> Result<Option<String>, Trouble> {
    let rows = asking.rows("SHOW max_slot_wal_keep_size").await?;
    let limit = rows.into_iter().flatten().flatten().next();
    Ok((limit.as_deref() == Some("-1")).then(|| {
        "the database keeps its log without a limit while this does not run; \
         max_slot_wal_keep_size sets one, beyond which all is copied again"
            .to_owned()
    }))
}

/// A first record.
async fn begin<S: Sink>(
    source: &Source,
    sink: &S,
    place: Place,
    key: Vec<(String, String)>,
) -> Result<Record, Trouble> {
    let ids = sink.ids(None).await.map_err(Trouble::Shelf)?;
    if !ids.is_empty() {
        return Err(Trouble::Unfit(
            "the index holds documents that are of no table; drop it first".to_owned(),
        ));
    }
    let record = Record::new(source, place, key, Then::Follow);
    keep(sink, &record).await?;
    Ok(record)
}

/// The record to go on by: the one known, or another if what that says of
/// the table no longer holds.
async fn go_on<S: Sink>(
    source: &Source,
    sink: &S,
    asking: &mut Connection,
    (known, place, key): (Record, Place, Vec<(String, String)>),
) -> Result<Record, Trouble> {
    let is_same = known.place == place
        && known.key == key
        && known.publication.as_deref() == source.publication();
    if is_same && (matches!(known.phase, Phase::Opening(_)) || is_kept(asking, &known).await?) {
        return Ok(known);
    }
    if known.place.is_beside(&place) {
        let _removed = asking.ask(&known.removal()).await?;
    }
    if known.key != key {
        // The documents are named otherwise.
        sink.clear().await.map_err(Trouble::Shelf)?;
    }
    let record = Record::new(source, place, key, Then::Sweep);
    keep(sink, &record).await?;
    Ok(record)
}

/// Whether the database still has the slot and the publication of `record`,
/// and all of the log since.
async fn is_kept(asking: &mut Connection, record: &Record) -> Result<bool, Trouble> {
    // The names have nothing to quote but those of others.
    let publication = postgres_protocol::escape::escape_literal(record.publication());
    let rows = asking
        .rows(&format!(
            "SELECT FROM pg_catalog.pg_replication_slots s, pg_catalog.pg_publication p \
             WHERE s.slot_name = '{}' AND s.wal_status <> 'lost' AND p.pubname = {}",
            record.slot,
            publication.trim_start()
        ))
        .await?;
    Ok(!rows.is_empty())
}

/// Makes the publication and the slot of `record`, in place of any that was
/// left as this stopped before.
async fn make(asking: &mut Connection, found: &Found, record: &Record) -> Result<(), Trouble> {
    let _removed = asking.ask(&record.removal()).await?;
    if record.publication.is_none() {
        // First, as the slot tells only by publications that were there.
        found.publish(asking, &record.slot).await?;
    }
    let _made = asking
        .ask(&format!(
            "SELECT pg_catalog.pg_create_logical_replication_slot('{}', 'pgoutput')",
            record.slot
        ))
        .await?;
    Ok(())
}
