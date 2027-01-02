//! Memory-first storage engine for Oleaph DB.
//!
//! The whole state lives in memory; durability comes from the write-ahead
//! log in [`oleaph_wal`] and from snapshots. A [`Db`] is one directory:
//!
//! ```text
//! <dir>/LOCK        held while the database is open
//! <dir>/wal/        write-ahead log segments
//! <dir>/snapshots/  the latest snapshot
//! ```
//!
//! Writes go through a single commit thread that batches whatever is
//! waiting, appends it to the log with one `fdatasync` (group commit),
//! applies it to memory in log order, and only then answers the writers.
//! A write that returned is therefore durable and visible to every read
//! that starts after it.
//!
//! Every write gets a [`Version`], its log sequence number, and the state
//! keeps each key's values back to a [`Retention`] horizon, so a [`View`]
//! reads the state as it was at any version since. [`Db::begin`] starts a
//! [`Txn`]: it reads one version, holds its writes back, and commits them
//! only if no write after that version touched a key it read or a range it
//! scanned. Committed transactions are serializable.
//!
//! [`Db::open`] loads the latest snapshot and replays the log records after
//! it. [`Db::checkpoint`] writes a new snapshot and drops the log segments
//! it covers.
//!
//! ```
//! # fn main() -> Result<(), oleaph_storage::Error> {
//! use oleaph_storage::{Db, Options, WriteBatch};
//!
//! let dir = tempfile::tempdir()?;
//! let db = Db::open(dir.path(), Options::default())?;
//! db.write(WriteBatch::new().put("fruit", "apple").put("veg", "leek"))?;
//! assert_eq!(db.get(b"fruit").as_deref(), Some(b"apple".as_slice()));
//! # Ok(())
//! # }
//! ```

mod across;
mod command;
mod db;
mod error;
pub mod group;

mod lifetime;
mod outcome;
mod span;
mod state;
mod telling;
mod version;

pub use across::{Deadline, Moments, Primary, Stamp, TxnId};
pub use command::ahead::{Ahead, Claim, Nearby, Scouting, run_apart};
pub use command::app::{AppName, BadAppName, is_label};
pub use command::body::Chance;
pub use command::body::{Access, Card, Digest, Kind, Need, Parameter, Random, Release, Writing};
pub use command::call::Caller;
pub use command::call::{CONNECTION_ID, CONNECTION_MESSAGE, connection_of};
pub use command::call::{Call, Callee, Duty, Language, Target};
pub use command::hand::{Hand, Passage, Piece};
pub use command::install::{
    Allowance, Backed, BadBodies, BadBucketName, BadConfig, BadCurb, BadDaemonName, BadDaemons,
    BadDestination, BadEdition, BadFuel, BadGrant, BadHeap, BadLimits, BadPart, BadPauses,
    BadReads, BadRecording, BadSearchable, BadShown, BadSignIns, BadSizes, BadWriters, Bodies,
    BucketName, Candidate, Config, Curb, DaemonName, Daemons, Debut, Destination, Destinations,
    Edition, Editions, Exceeds, Fuel, Given, Grant, Grants, Heap, Install, Lacked, Limits, Lineup,
    Listed, Manifest, Measure, Packed, Pause, Pauses, Pausing, ReadFuel, Reads, Recording,
    Revision, Role, Searchable, Shown, SignInApp, SignIns, Sizes, Start, Steer, Unmade, Unpacked,
    Writers,
};
pub use command::kept::area::Installed;
pub use command::kept::area::mails::Posting;
pub use command::kept::area::requests::Inquiry;
pub use command::kept::area::timers::{Letter, Timer};
pub use command::kept::modules::{
    Held as HeldModules, Modules, body as module, fetch_modules_with, found as found_module,
    keep as keep_module,
};
pub use command::kept::rewriting::{Rewriting, Snag, Stopped};
pub use command::kept::running::course::Halting;
pub use command::kept::running::keeping::{
    CDN_CACHE_CONTROL, DRAWN_BY, KEPT_WHILE, KEPT_WHILE_READ, drawn_by,
};
pub use command::kept::running::leaving::Leaving;
pub use command::kept::running::log::{Scribe, log, log_with, place_of};
pub use command::kept::running::{
    Awaited, Body, Calling, Claims, Face, Interpret, Kept, Ran as CallRan, Readiness, Touches,
    UNSENT, Unadmitted, Uncatalogued, Unregistered, admit, built, catalog, face, formats,
    interpret_with, limits, prepare, readiness, register,
};
pub use command::kept::shadow::{Shadowing, Trying};
pub use command::kept::usage::Spent;
pub use command::kept::usage::charge::{Charge, ENTRIES, OBJECTS};
pub use command::outcall::addressee::{Addressee, MODELS};
pub use command::outcall::awaited::{Answers, Asking, Want, Wanted};
pub use command::outcall::cause::Cause;
pub use command::outcall::daemon::{DaemonCall, DaemonTurn};
pub use command::outcall::inbound::Incoming;
pub use command::outcall::journal::{Fault, Others, Page, ROUTE, Told, Toll};
pub use command::outcall::mail::{
    Dispatch, LARGEST as LARGEST_MAIL, LIFE as MAIL_LIFE, Line, Mail, MailId, Mailed, Posted,
};
pub use command::outcall::message::{Delivery, LIFE as MESSAGE_LIFE, Message, MessageId};
pub use command::outcall::signed::{Clock, Forged, MOST_AHEAD, RequestHead, SignedRequest};
pub use command::outcall::{
    Fetched, Header, Method, Outcall, OutcallId, Outcalled, Recipient, Replied, Request, Response,
    Sent, Unanswered, Unmethodical,
};
pub use command::script::asked::{Asked, Published, Said};
pub use command::script::library::{Library, Registered, Writes};
pub use command::script::scout::{Missing, Scout, Settling};
pub use command::script::{
    Act, Beat, Bounds, Draw, Edit, Graphing, Holding, Lives, MOST_LISTED, Mark, Member, Members,
    Op, Quota, Ran, Renew, Score, Scored, Scores, Script, Session, Side, Unread, Watch, When,
    Within, integer,
};
pub use command::two_phase::{
    Author, Collect, Contents, Decide, Decided, Decision, Decisions, Handing, MAX_PARTS, Outline,
    OutlineDigest, Part, PartDigest, Prepare, Way, Whole,
};
pub use command::txn::{KvOp, ReadOnly, Transaction, WriteBatch};
pub use command::{Command, Encoded};
pub use db::draft::{Draft, Finished, KeyValue};
pub use db::{Db, Options, Txn};
pub use error::{Error, Result, SnapshotDamage};
pub use oleaph_codec::DecodeError;
pub use oleaph_cohort::{BadShare, Cohort, Failed, Failing, Person, Share};
pub use oleaph_logs::{Entry as LogEntry, Level, Lines, Place};
pub use oleaph_pages::{Checkpoint, Pages, PagesError};
pub use oleaph_rates::Asked as Requests;
pub use oleaph_tree::{Tree, TreeError};
pub use oleaph_wal::{Lsn, RecoveryReport};
pub use outcome::{
    Abort, Answer, Barred, Failure, Interpreted, Metered, Outcome, Pledge, Stale, Unhanded,
};
pub use telling::Telling;

pub use command::script::seek::{Hit, MOST_HITS, Searched, Seek, Seeking};
pub use command::script::worked::{Recalled, Recalling, Worked, Working};
pub use lifetime::{Ends, Expired, Lifetime, Parcel, ParcelDigest, Stored};
pub use oleaph_codec::Order;
pub use oleaph_cow::Packed as KeyRow;
pub use span::{
    BadWhereabouts, End, Limit, Prefix, Reach, SpaceId, Span, Spans, Whereabouts, Window,
};
pub use state::InMemory;
pub use state::{
    Adopted, AnyMedium, AnyRange, Belongings, Budget, Checkpoints, Chunk, ChunkBytes, Chunks,
    Coming, Cut, Depth, Earlier, Entered, Entry, Export, Fate, Fielded, FieldedRange, FieldedState,
    Folded, Folding, Footprint, Forgotten, Freezing, Gathered, Gathering, Gathers, Held, History,
    Housing, Keeping, KeyLeaf, Keys, KvState, KvStateOn, Laid, Lanes, Layering, Left, Lock, Medium,
    Memory, MemoryRange, Mend, Mending, Merged, Merging, Moving, Named, Naming, Noted, Notes,
    Older, Outgrown, Paged, PagedCheckpoint, PagedError, PagedRange, PagedState, Parted, Parting,
    Past, Record, Refresh, Refreshed, Restrata, Returning, Room, Shelf, Shelved, Shelving, Sought,
    Sowing, Sown, Sows, Stage, Standing, StateLeaves, Stock, Strata, StrataRange, Stratified,
    Stretch, Sure, Swept, Tile, Trailing, Trials, Tried, Uncut, Unlisted, Unshown, Versions, View,
    Witness, Written, fits_in_area,
};
pub use version::{HistoryLimit, Retention, Unreadable, Unsettled, Version};
