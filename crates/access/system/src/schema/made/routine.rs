//! The functions that a catalog declares.

mod gives;

use leaph_gql::ast::ValueType;
use leaph_sql::schema::Volatility;
use leaph_sql::{Language, OnNull};
use oleaph_gql::{Callee, Function, Value};

use self::gives::Gives;
use super::Ground;
use crate::cell::{Cell as _, NO, YES};
use crate::home::{Home, Placed};
use crate::kind::Kind;
use crate::object::Oid;
use crate::said::{quoted, told};
use crate::schema::column::{Column, Filling};
use crate::schema::enumerated::Labels;

/// What `pg_language` calls `language`, and the number that it has there.
pub(crate) const fn listed_language(language: Language) -> (Oid, &'static str) {
    match language {
        Language::Sql => (Oid::new(14), "sql"),
        Language::Plpgsql => (Oid::new(13_498), "plpgsql"),
    }
}

/// A function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Routine {
    id: Oid,
    callee: Callee,
    placed: Placed,
    /// What it takes, without a name where that is not said.
    takes: Vec<Column>,
    gives: Gives,
    on_null: OnNull,
    volatility: Volatility,
    language: Language,
    written: String,
}

/// A value of the type `of`, as what has this number and name: nobody is told how that is
/// made more precise.
fn value(number: i16, name: &str, of: &ValueType, ground: Ground<'_>) -> Column {
    let kind = Kind::of(of);
    let kind = if kind.element().is_some() {
        Kind::many(kind.scalar())
    } else {
        Kind::one(kind.scalar())
    };
    let labels = Labels::of(of, ground.types);
    Column::new(number, name.to_owned(), kind).labelled(labels)
}

/// What the type of `value` is called in a statement.
fn spoken(value: &Column) -> String {
    let declared = value.of_declared();
    declared.map_or_else(|| value.kind().full(), |of| of.spoken().to_owned())
}

/// Each of `values`, and after that what `more` says of it.
fn listed(values: &[Column], more: impl Fn(&Column) -> String) -> String {
    let values = values.iter().map(|value| {
        let name = Some(value.name()).filter(|name| !name.is_empty());
        let name = name.map(|name| format!("{} ", quoted(name)));
        let name = name.unwrap_or_default();
        format!("{name}{}{}", spoken(value), more(value))
    });
    values.collect::<Vec<_>>().join(", ")
}

impl Routine {
    /// `function` of the catalog of `ground`, which `callee` tells from the others; `None`
    /// when there have been too many changes to do so.
    pub(in crate::schema) fn new(
        (callee, function): (&Callee, &Function),
        ground: Ground<'_>,
    ) -> Option<Self> {
        let takes = (1..).zip(function.takes());
        let takes = takes.map(|(number, (own, of, default))| {
            let one = value(number, own.unwrap_or_default(), of, ground);
            let says = default.map(|default| {
                let default = ground.searched.expressed(default);
                Filling::Default(Oid::NONE, told(&default, &spoken(&one), one.kind()))
            });
            one.filled(says)
        });
        let takes: Vec<_> = takes.collect();
        Some(Self {
            id: Oid::since(function.since())?,
            callee: callee.clone(),
            placed: ground.placed(callee.name()),
            gives: Gives::new(&function.returns(), takes.len(), ground)?,
            takes,
            on_null: function.on_null(),
            volatility: function.volatility(),
            language: function.language(),
            written: function.written().to_owned(),
        })
    }

    /// What it is known by.
    pub(crate) const fn id(&self) -> Oid {
        self.id
    }

    /// Whether `callee` tells it from the others in the catalog.
    pub(crate) fn is_told_by(&self, callee: &Callee) -> bool {
        self.callee == *callee
    }

    /// Whether it is in `home`, called as `other` is there and taking the same.
    pub(crate) fn is_called_as(&self, other: &Self, home: &Home) -> bool {
        let (placed, own) = (&self.placed, &other.placed);
        placed.home() == home
            && placed.name() == own.name()
            && self.callee.takes() == other.callee.takes()
    }

    /// Where it is, and its name there.
    pub(crate) const fn placed(&self) -> &Placed {
        &self.placed
    }

    /// Whether it takes values of the types `takes`, one after another.
    pub(crate) fn has_types(&self, takes: &[Oid]) -> bool {
        let own = self.takes.iter().map(|taken| taken.type_id().0);
        own.eq(takes.iter().copied())
    }

    /// What it gives, as a statement says it.
    pub(crate) fn result(&self) -> String {
        self.gives.spoken()
    }

    /// The types of what it takes, one after another.
    pub(crate) fn types(&self) -> String {
        let takes = self.takes.iter().map(spoken);
        takes.collect::<Vec<_>>().join(",")
    }

    /// What it takes, as a statement says it that tells it from others.
    pub(crate) fn identity(&self) -> String {
        listed(&self.takes, |_| String::new())
    }

    /// What it takes, as a statement says it.
    pub(crate) fn arguments(&self) -> String {
        listed(&self.takes, |taken| {
            let default = taken.preset().map(|default| format!(" DEFAULT {default}"));
            default.unwrap_or_default()
        })
    }

    /// The statement that declares it.
    pub(crate) fn definition(&self) -> String {
        let how = match self.volatility {
            Volatility::Immutable => Some("IMMUTABLE"),
            Volatility::Stable => Some("STABLE"),
            Volatility::Volatile => None,
        };
        let on_null = match self.on_null {
            OnNull::Called => None,
            OnNull::Null => Some("STRICT"),
        };
        let facts: Vec<_> = how.into_iter().chain(on_null).collect();
        let facts = if facts.is_empty() {
            String::new()
        } else {
            format!(" {}\n", facts.join(" "))
        };
        let body = self.query().map_or_else(
            || self.written.clone(),
            |query| {
                let mut tag = "$function".to_owned();
                while query.contains(&tag) {
                    tag.push('x');
                }
                format!("AS {tag}${query}{tag}$")
            },
        );
        format!(
            "CREATE OR REPLACE FUNCTION {}({})\n RETURNS {}\n LANGUAGE {}\n{facts}{body}\n",
            self.placed.whole(),
            self.arguments(),
            self.result(),
            listed_language(self.language).1,
        )
    }

    /// The text that says what it does; `None` when its statement does that itself.
    fn query(&self) -> Option<&str> {
        let mut words = self.written.split_whitespace();
        let first = words.next().unwrap_or_default();
        // No query begins with either, and steps do with the second.
        let is_own = self.language == Language::Sql
            && ["return", "begin"]
                .map(|word| first.eq_ignore_ascii_case(word))
                .contains(&true);
        (!is_own).then_some(&self.written)
    }

    /// What `pg_proc` has of it, where `owner` has declared it.
    pub(crate) fn row(&self, owner: Oid) -> Vec<(&'static str, Value)> {
        let takes = self.takes.iter().map(|taken| taken.type_id().0);
        let gives = self.gives.columns();
        let names = self.takes.iter().chain(gives).map(Column::name);
        let is_named = names.clone().any(|name| !name.is_empty());
        let count = |many: usize| i16::try_from(many).ok().cell();
        let presets = self.takes.iter().filter_map(Column::preset);
        let presets: Vec<_> = presets.collect();
        let volatility = match self.volatility {
            Volatility::Immutable => 'i',
            Volatility::Stable => 's',
            Volatility::Volatile => 'v',
        };
        let query = self.query();
        let is_set = self.gives.is_set();
        let all = (!gives.is_empty()).then(|| {
            let own = self.takes.iter().map(|one| (one, 'i'));
            let all = own.chain(gives.iter().map(|one| (one, 't')));
            let all = all.map(|(one, mode)| (one.type_id().0, mode));
            all.unzip::<_, _, Vec<_>, Vec<_>>()
        });
        let (all, modes) = all.unzip();
        let row = [
            ("oid", self.id.cell()),
            ("proname", self.placed.name().cell()),
            ("pronamespace", self.placed.home().oid().cell()),
            ("proowner", owner.cell()),
            ("prolang", listed_language(self.language).0.cell()),
            ("procost", 100_f32.cell()),
            ("prorows", if is_set { 1000_f32 } else { 0_f32 }.cell()),
            ("provariadic", Oid::NONE.cell()),
            ("prosupport", Oid::NONE.cell()),
            ("prokind", 'f'.cell()),
            ("prosecdef", false.cell()),
            ("proleakproof", false.cell()),
            ("proisstrict", (self.on_null == OnNull::Null).cell()),
            ("proretset", is_set.cell()),
            ("provolatile", volatility.cell()),
            ("proparallel", 'u'.cell()),
            ("pronargs", count(self.takes.len())),
            ("pronargdefaults", count(presets.len())),
            ("prorettype", self.gives.type_id().cell()),
            ("proargtypes", takes.collect::<Vec<_>>().cell()),
            ("proallargtypes", all.cell()),
            ("proargmodes", modes.cell()),
            (
                "proargnames",
                is_named.then(|| names.collect::<Vec<_>>()).cell(),
            ),
            // `pg_get_expr` shows it as it is.
            (
                "proargdefaults",
                (!presets.is_empty()).then(|| presets.join(", ")).cell(),
            ),
            ("prosrc", query.unwrap_or_default().cell()),
            (
                "prosqlbody",
                query.map_or_else(|| Some(&*self.written), |_| None).cell(),
            ),
        ];
        row.into()
    }

    /// What no other is called, and where it is in `database`.
    fn specific(&self, database: &str) -> [(&'static str, Value); 3] {
        let name = format!("{}_{}", self.placed.name(), self.id.get());
        [
            ("specific_catalog", database.cell()),
            ("specific_schema", self.placed.home().name().cell()),
            ("specific_name", name.cell()),
        ]
    }

    /// Its row of `information_schema.routines`.
    pub(crate) fn information(&self, database: &str) -> Vec<(&'static str, Value)> {
        let told = |is_so| if is_so { YES } else { NO }.cell();
        let (_, language) = listed_language(self.language);
        let body = match self.language {
            Language::Sql => "SQL",
            Language::Plpgsql => "EXTERNAL",
        };
        let own = [
            ("routine_catalog", database.cell()),
            ("routine_schema", self.placed.home().name().cell()),
            ("routine_name", self.placed.name().cell()),
            ("routine_type", "FUNCTION".cell()),
            ("dtd_identifier", "0".cell()),
            ("routine_body", body.cell()),
            ("routine_definition", self.query().cell()),
            ("external_language", language.to_uppercase().cell()),
            ("parameter_style", "GENERAL".cell()),
            (
                "is_deterministic",
                told(self.volatility == Volatility::Immutable),
            ),
            ("sql_data_access", "MODIFIES".cell()),
            ("is_null_call", told(self.on_null == OnNull::Null)),
            ("schema_level_routine", YES.cell()),
            ("max_dynamic_result_sets", 0_i32.cell()),
            ("security_type", "INVOKER".cell()),
            ("as_locator", NO.cell()),
            ("is_udt_dependent", NO.cell()),
        ];
        let gives = self.gives.information(database);
        let specific = self.specific(database).into_iter();
        specific.chain(own).chain(gives).collect()
    }

    /// The rows of `information_schema.parameters` for what it takes,
    /// and for the columns that it says.
    pub(crate) fn parameters(&self, database: &str) -> Vec<Vec<(&'static str, Value)>> {
        let takes = self.takes.iter().map(|taken| (taken, "IN"));
        let all = takes.chain(self.gives.columns().iter().map(|given| (given, "OUT")));
        let all = all.map(|(taken, mode)| {
            let name = Some(taken.name()).filter(|name| !name.is_empty());
            let own = [
                ("ordinal_position", i32::from(taken.number()).cell()),
                ("parameter_mode", mode.cell()),
                ("is_result", NO.cell()),
                ("as_locator", NO.cell()),
                ("parameter_name", name.cell()),
                ("dtd_identifier", taken.number().to_string().cell()),
                ("parameter_default", taken.preset().cell()),
            ];
            let of = taken.says(database).into_iter();
            let of = of.filter(|(what, _)| *what == "data_type" || what.starts_with("udt_"));
            let specific = self.specific(database).into_iter();
            specific.chain(own).chain(of).collect()
        });
        all.collect()
    }

    /// The rows of `pg_depend` for the types that are declared and that it goes by, where
    /// functions are known by `functions` and types by `types`.
    pub(crate) fn needs(&self, (functions, types): (Oid, Oid)) -> Vec<[(&'static str, Value); 7]> {
        let taken = self.takes.iter();
        let taken = taken.filter_map(|value| Some(value.of_declared()?.oid()));
        let mut needed: Vec<_> = self.gives.declared().chain(taken).collect();
        needed.sort_unstable();
        needed.dedup();
        let rows = needed.into_iter().map(|of| {
            [
                ("classid", functions.cell()),
                ("objid", self.id.cell()),
                ("objsubid", 0_i32.cell()),
                ("refclassid", types.cell()),
                ("refobjid", of.cell()),
                ("refobjsubid", 0_i32.cell()),
                ("deptype", 'n'.cell()),
            ]
        });
        rows.collect()
    }
}
