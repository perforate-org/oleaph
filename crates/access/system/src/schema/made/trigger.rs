//! What the tables of a catalog have done as rows are written.

use leaph_sql::schema::{Level, Timing, TriggerEvent, Version};
use oleaph_gql::{Name, Trigger as Declared, Value};

use super::{Ground, Source};
use crate::cell::Cell as _;
use crate::home::{Placed, Searched};
use crate::object::{Oid, Sort};
use crate::said::{Naming, literal, quoted};

/// A trigger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trigger {
    id: Oid,
    name: String,
    /// The table that it is of.
    table: (Oid, Placed),
    timing: Timing,
    level: Level,
    /// What it calls the tables of all the rows as they were and as they are.
    tables: [Option<String>; 2],
    /// What it is for, and how many of the table are called for the same before it, and it.
    events: Vec<(TriggerEvent, i32)>,
    /// The columns that an update is to say something of.
    of: Vec<(i16, String)>,
    when: Option<String>,
    function: (Oid, Placed),
    arguments: Vec<String>,
}

/// Those of all tables in the catalog of `ground`.
pub(in crate::schema) fn triggers(ground: Ground<'_>) -> Vec<Trigger> {
    let tables = ground.catalog.standing().map(|(rows, table)| Source {
        ground,
        rows,
        table,
    });
    tables.flat_map(|table| of_table(&table)).collect()
}

/// Those of `table`.
fn of_table(table: &Source<'_>) -> Vec<Trigger> {
    let triggers = table.table.triggers().iter().enumerate();
    let triggers = triggers.filter_map(|(nth, declared)| of_one(table, nth, declared));
    triggers.collect()
}

/// `declared`, the `nth` of `table`; `None` when that has too many.
fn of_one(table: &Source<'_>, nth: usize, declared: &Declared) -> Option<Trigger> {
    let of = table.found(declared.of())?;
    let all = table.table.triggers();
    let order = |event: TriggerEvent| {
        let before = all.iter().take(nth);
        let before = before
            .filter(|theirs| theirs.timing() == declared.timing())
            .filter(|theirs| theirs.level() == declared.level())
            .filter(|theirs| theirs.events().any(|one| one == event))
            .count();
        Some((event, i32::try_from(before).ok()?.checked_add(1)?))
    };
    let of = of
        .iter()
        .map(|column| (column.number(), column.name().to_owned()));
    Some(Trigger {
        id: Oid::of(Sort::Trigger, table.rows, nth)?,
        name: declared.name().as_str().to_owned(),
        table: table.known()?,
        timing: declared.timing(),
        level: declared.level(),
        tables: Version::ALL.map(|version| declared.table_of(version).map(str::to_owned)),
        events: declared.events().map(order).collect::<Option<_>>()?,
        of: of.collect(),
        when: declared.when().map(str::to_owned),
        function: called(&declared.function(), table.ground)?,
        arguments: declared.arguments().map(str::to_owned).collect(),
    })
}

/// The function called `name` in the catalog of `ground` that takes nothing.
fn called(name: &Name, ground: Ground<'_>) -> Option<(Oid, Placed)> {
    let mut functions = ground.catalog.functions();
    let (_, function) = functions
        .find(|(callee, function)| callee.name() == name && function.takes().next().is_none())?;
    Some((Oid::since(function.since())?, ground.placed(name)))
}

/// What a statement calls `event`, and the bit of it in `tgtype`.
const fn told(event: TriggerEvent) -> (&'static str, i16) {
    match event {
        TriggerEvent::Insert => ("INSERT", 1 << 2),
        TriggerEvent::Delete => ("DELETE", 1 << 3),
        TriggerEvent::Update => ("UPDATE", 1 << 4),
    }
}

impl Trigger {
    /// What it is known by.
    pub(crate) const fn id(&self) -> Oid {
        self.id
    }

    /// What its table is known by.
    pub(crate) const fn table(&self) -> Oid {
        self.table.0
    }

    /// Whether it is for `event`.
    fn sees(&self, event: TriggerEvent) -> bool {
        self.events.iter().any(|(one, _)| *one == event)
    }

    /// What it does, as a statement says it that names as `searched` has it.
    fn action(&self, searched: &Searched) -> String {
        let arguments = self.arguments.iter().map(|told| literal(told));
        let arguments = arguments.collect::<Vec<_>>().join(", ");
        let function = searched.spoken(&self.function.1);
        format!("EXECUTE FUNCTION {function}({arguments})")
    }

    /// The statement that declares it.
    pub(crate) fn definition(&self, naming: Naming, searched: &Searched) -> String {
        // As `PostgreSQL` has them one after another.
        let events = [
            TriggerEvent::Insert,
            TriggerEvent::Delete,
            TriggerEvent::Update,
        ];
        let events = events.iter().filter(|event| self.sees(**event));
        let events = events.map(|event| {
            let (name, _) = told(*event);
            if *event == TriggerEvent::Update && !self.of.is_empty() {
                let of = self.of.iter().map(|(_, column)| quoted(column));
                format!("{name} OF {}", of.collect::<Vec<_>>().join(", "))
            } else {
                name.to_owned()
            }
        });
        let when = self.when.as_ref().map(|when| match naming {
            Naming::Whole => format!("WHEN (({when})) "),
            Naming::Short => format!("WHEN ({when}) "),
        });
        let tables = Version::ALL.iter().zip(&self.tables);
        let tables = tables.filter_map(|(version, name)| {
            let version = version.name().to_ascii_uppercase();
            Some(format!("{version} TABLE AS {} ", quoted(name.as_deref()?)))
        });
        let mut tables: String = tables.collect();
        if !tables.is_empty() {
            tables.insert_str(0, "REFERENCING ");
        }
        format!(
            "CREATE TRIGGER {} {} {} ON {} {tables}FOR EACH {} {}{}",
            quoted(&self.name),
            self.timing.name(),
            events.collect::<Vec<_>>().join(" OR "),
            searched.worded(&self.table.1, naming),
            self.level.name(),
            when.unwrap_or_default(),
            self.action(searched),
        )
    }

    /// Its row of `pg_trigger`.
    pub(crate) fn row(&self) -> [(&'static str, Value); 19] {
        let events = self.events.iter().map(|(event, _)| told(*event).1);
        let level = match self.level {
            Level::Row => 1,
            Level::Statement => 0,
        };
        let timing = match self.timing {
            Timing::Before => 1 << 1,
            Timing::After => 0,
        };
        let how = events.chain([level, timing]).fold(0, |all, bit| all | bit);
        let [old, new] = &self.tables;
        let of = self.of.iter().map(|(number, _)| *number);
        let arguments = self.arguments.iter();
        let arguments = arguments.flat_map(|told| told.bytes().chain([0]));
        [
            ("oid", self.id.cell()),
            ("tgrelid", self.table.0.cell()),
            ("tgparentid", Oid::NONE.cell()),
            ("tgname", self.name.as_str().cell()),
            ("tgfoid", self.function.0.cell()),
            ("tgtype", how.cell()),
            ("tgenabled", 'O'.cell()),
            ("tgisinternal", false.cell()),
            ("tgconstrrelid", Oid::NONE.cell()),
            ("tgconstrindid", Oid::NONE.cell()),
            ("tgconstraint", Oid::NONE.cell()),
            ("tgdeferrable", false.cell()),
            ("tginitdeferred", false.cell()),
            ("tgnargs", i16::try_from(self.arguments.len()).ok().cell()),
            ("tgattr", of.collect::<Vec<_>>().cell()),
            ("tgargs", Value::Bytes(arguments.collect())),
            ("tgqual", self.when.clone().cell()),
            ("tgoldtable", old.clone().cell()),
            ("tgnewtable", new.clone().cell()),
        ]
    }

    /// Its rows of `information_schema.triggers`, one for each event.
    pub(crate) fn information(
        &self,
        database: &str,
        searched: &Searched,
    ) -> impl Iterator<Item = [(&'static str, Value); 14]> {
        let placed = &self.table.1;
        let action = self.action(searched);
        let [old, new] = &self.tables;
        self.events.iter().map(move |(event, order)| {
            [
                ("trigger_catalog", database.cell()),
                ("trigger_schema", placed.home().name().cell()),
                ("trigger_name", self.name.as_str().cell()),
                ("event_manipulation", told(*event).0.cell()),
                ("event_object_catalog", database.cell()),
                ("event_object_schema", placed.home().name().cell()),
                ("event_object_table", placed.name().cell()),
                ("action_order", order.cell()),
                (
                    "action_condition",
                    self.when.as_ref().map(|when| format!("({when})")).cell(),
                ),
                ("action_statement", action.as_str().cell()),
                ("action_orientation", self.level.name().cell()),
                ("action_timing", self.timing.name().cell()),
                ("action_reference_old_table", old.clone().cell()),
                ("action_reference_new_table", new.clone().cell()),
            ]
        })
    }
}
