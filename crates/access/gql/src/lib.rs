//! GQL and SQL over a graph, from the text of a query to its answer.
//!
//! The crate knows no shard and no client: whoever asks says how the graph
//! is read ([`Graph`]), so a query runs the same wherever that is.
//!
//! A graph knows its labels and properties by numbers; a query knows them
//! by names. A [`Catalog`] says which number each name goes by.
//!
//! A query goes through four forms,
//! each in a module of its own:
//!
//! 1. [`Parsed`]: its [`Text`], which `leaph-gql` or `leaph-sql` parses and
//!    `leaph-gql-planner` plans, whichever the language;
//! 2. [`Query`]: the plan in steps of this crate, its names resolved to
//!    numbers. What is not supported is refused here;
//! 3. [`Found`]: rows through the steps, reading the graph;
//! 4. [`Answer`]: the rows as values, the graph shown as records.
//!
//! One that changes the graph is an [`Edit`] in place of a [`Query`]. It
//! writes nothing itself: it says which [`Changes`] it comes to.

mod catalog;
mod parsed;
mod plan;
mod query;
mod row;
mod run;
mod spread;

pub use catalog::columns::Laying;
pub use catalog::index::by::{By, Direction, Nulls, Sorted, Unsorted};
pub use catalog::index::entry::{Doubled, Place, Seen, Sought, Stretch, Upkeep};
pub use catalog::index::farness::score_of;
pub use catalog::index::part::{Extent as IndexExtent, Part as IndexPart, Unordered};
pub use catalog::index::scoring::{
    Among, Look, Population, Scored, Scoring, Topic, Vector, shortlist,
};
pub use catalog::index::{
    Building, Carriers, Contents, End, Finds, Index, IndexId, Indexes, Phase, Purpose, Sharing,
    Unindexed,
};
pub use catalog::layout::Unlaid;
pub use catalog::layout::{Bond, Numbered};
pub use catalog::mark::Mark;
pub use catalog::name::{BadName, Name, PUBLIC, Path, TEMPORARY};
pub use catalog::permit::condition::{
    Comparison, Heading, Leg, Proviso, Test, Tip, Trail, Unconditional,
};
pub use catalog::permit::criterion::Criterion;
pub use catalog::permit::recalled::Recall;
pub use catalog::permit::rule::Fact;
pub use catalog::permit::sub_graph::SubGraph;
pub use catalog::permit::writable::Act;
pub use catalog::permit::written::{Requirement, wording};
pub use catalog::permit::{Allowed, Extent, Permit, Right, Selected};
pub use catalog::source::Callee;
pub use catalog::source::Clause;
pub use catalog::spelled::{Properties, Spelled};
pub use catalog::system::{Lore, Missed, Sheet, Untold};
pub use catalog::table::alteration::recounting::Recounting;
pub use catalog::table::alteration::remaking::remade;
pub use catalog::table::alteration::renaming::{adopted, recalls, unenumerated};
pub use catalog::table::alteration::{Alteration, Moving};
pub use catalog::table::comment::Subject;
pub use catalog::table::constraint::condition::{Binds, Condition};
pub use catalog::table::constraint::key::{Key, Rank};
pub use catalog::table::constraint::reference::{Action, Actions, Checked, Reference};
pub use catalog::table::constraint::timing::{Timed, Timing, Untimed};
pub use catalog::table::domain::{Check, Domain};
pub use catalog::table::kind::Enumerated;
pub use catalog::table::preset::{Filling, Giving, Occasion, Uuids};
pub use catalog::table::rows::Discarded;
pub use catalog::table::rules::{About, Blamed, Shown};
pub use catalog::table::rules::{Breach, Why};
pub use catalog::table::sequence::{Resume, Separate, Sequence, Unsequenced};
pub use catalog::table::view::lent::Lent;
pub use catalog::table::view::routine::Function;
pub use catalog::table::view::trigger::{Trigger, triggered, untriggered};
pub use catalog::table::view::{Instead, Regard, Virtual, taught};
pub use catalog::table::{
    Column, More, Need, Openness, Orphan, Reliance, Rows, Sort, Storage, Table, Tables, Thing,
    Undeclared,
};
pub use catalog::{Catalog, Named, Unnamed};
pub use leaph_gql::Value;
pub use leaph_gql::postgres::CatalogFunction;
pub use leaph_gql::value::uuid::Uuid;
pub use leaph_gql_eval::store::{NotStored, store};
pub use leaph_sql::Heeded as CheckedAt;
pub use leaph_sql::Verb;
pub use leaph_sql::catalog::{ColumnType, Namespace, SystemTable};
pub use oleaph_shares::{Lease, Room};
pub use parsed::defining::derived::Derived;
pub use parsed::defining::derived::likened::Likened;
pub use parsed::defining::derived::refreshed::Refill;
pub use parsed::defining::falling::{Fallout, Remark, Taken};
pub use parsed::defining::renames::Renaming;
pub use parsed::defining::types::Relabelling;
pub use parsed::defining::untaught;
pub use parsed::defining::views::triggers::statement as declares;
pub use parsed::defining::{Defining, Definition, Pace, Piece, TableChange, Target};
pub use parsed::explaining::Explaining;
pub use parsed::indexing::{Dependents, IndexChange, Key as IndexKey, Labeled, Otherwise, Wanted};
pub use parsed::permitting::granting::{Granting, Whom};
pub use parsed::permitting::{Permission, Permitting};
pub use parsed::shape::{Asks, Shape, labels};
pub use parsed::text::{Text, numbered};
pub use parsed::views::{Lending, lending, qualified};
pub use parsed::{Parsed, Unfit};
pub use plan::SystemQuery;
pub use plan::column::ResultColumn;
pub use plan::given::{INTERVALS, NOW, USER, ZONE, time};
pub use plan::lower::Refused;
pub use query::aftermath::Aftermath;
pub use query::answer::Outcome;
pub use query::answer::frame;
#[cfg(feature = "json")]
pub use query::answer::json;
pub use query::answer::pages::Pages;
pub use query::answer::{Answer, Answered, Unplaced};
pub use query::cause::Cause;
pub use query::draft::{Draft, Edited, Written};
pub use query::edit::Edit;
pub use query::recalled::{Memory, Recalled, Whose};
pub use query::statement::explained::{Explained, Telling};
pub use query::statement::{Hop, Misread, Missing, Statement, Way};
pub use query::system::tell;
pub use query::writer::{Ran, Writer};
pub use query::{Found, Query};
pub use run::batch::Effort;
pub use run::change::adapt::{Adapted, Part, adapt, ends_from};
pub use run::change::clear::{clear, ends_at};
pub use run::change::fill::{fill, fill_edges, numbered_edges, places};
pub use run::change::outline::Outline;
pub use run::change::settled::{Carrying, Held, Indexed, Newcomers, Numbers, Settled, Unkept};
pub use run::change::within::Whereabouts;
pub use run::facts::Staying;
pub use run::facts::changed::{Added, Changes, Linked, Moved, Revised, Rewritten, Shift, Unlinked};
pub use run::facts::claims::Claimed;
pub use run::facts::gathered::weight::weight;
pub use run::fault::{Bounding, Fault};
pub use run::graph::{
    Beginning, Counted, Distance, Graph, Heeded, Listing, Notice, Page, Paged, RecordOf, Records,
    Untellable,
};
pub use run::{Broken, apart};
pub use spread::Parted;
pub use spread::apart::Apart;
pub use spread::bulletin::Bulletin;
pub use spread::carried::Carried;
pub use spread::fragment::{Fragment, Going, Stage};
pub use spread::question::{Posed, Question, Told};
pub use spread::tallied::Tallied;
pub use spread::viewed::{View, Viewed};
