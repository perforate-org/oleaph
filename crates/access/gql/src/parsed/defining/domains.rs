//! Domains as statements declare them and change them.

use leaph_sql::schema::{
    AlterDomain, ColumnDefault, CreateDomain, DomainChange, DomainCheck, Dropped, Nullability,
    Part, Relation, Rename,
};
use oleaph_data::PropertyId;

use super::conditions::{of_columns, under};
use super::types::Relabelling;
use super::views::functions;
use super::{TableChange, Unmade, column, free, missing, name, plain, refused, types};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::domain::{Check, Domain};
use crate::catalog::table::preset::Preset;
use crate::catalog::table::{Need, Sort, Undeclared};

/// What `create` makes, by what `catalog` has.
pub(super) fn made(create: &CreateDomain, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let called = name(create.name())?;
    let kind = column::stored(create.value_type())?;
    let over = create.over().map(name).transpose()?;
    let mut domain = Domain::new(kind, over);
    domain = domain.needed(need(create.nullability()));
    let preset = preset(&domain, create.default(), catalog)?;
    domain = domain.preset_to(preset);
    for check in create.checks() {
        domain = ruled(domain, &called, check, catalog)?;
    }
    if let Ok(after) = catalog.confine(&called, &domain) {
        let _under = under(&after, &called, PropertyId::new(0))?;
    }
    Ok(TableChange::Confine(called, Box::new(domain)))
}

/// What `alter` makes, by what `catalog` has.
pub(super) fn altered(alter: &AlterDomain, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let called = name(alter.name())?;
    let (called, there) = found(&called, catalog)?;
    let domain = there.clone();
    let domain = match alter.change() {
        DomainChange::Default(value) => {
            let preset = preset(&domain, value.as_ref(), catalog)?;
            domain.preset_to(preset)
        }
        DomainChange::Nullability(nullability) => domain.needed(need(*nullability)),
        DomainChange::AddCheck(check) => ruled(domain, called, check, catalog)?,
        DomainChange::DropConstraint(drop) => {
            let gone = name(drop.name())?;
            let mut checks = there.checks().to_vec();
            checks.retain(|check| *check.name() != gone);
            if checks.len() == there.checks().len() {
                let otherwise = missing(drop.missing());
                return Ok(TableChange::Astray(Undeclared::NoKey(gone), otherwise));
            }
            domain.checking(checks)
        }
        _ => return Err(refused("this change of a domain").into()),
    };
    turned(called, domain, catalog)
}

/// The rule of a domain that `rename` has be called otherwise, if it is of one.
pub(super) fn renames(rename: &Rename) -> Option<&str> {
    if let (Relation::Domain, Part::Constraint(rule)) = (rename.relation(), rename.part()) {
        Some(rule)
    } else {
        None
    }
}

/// What `rename` makes of the rule `before` of a domain, by what `catalog` has.
pub(super) fn recalled(
    rename: &Rename,
    before: &str,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let [called, before, now] = [rename.name(), before, rename.to()].map(name);
    let (called, before, now) = (called?, before?, now?);
    let (called, there) = found(&called, catalog)?;
    if there.checks().iter().any(|check| *check.name() == now) {
        return Err(Undeclared::KeyExists(now).into());
    }
    let mut checks = there.checks().to_vec();
    let check = checks.iter_mut().find(|check| *check.name() == before);
    let check = check.ok_or(Undeclared::NoKey(before))?;
    *check = check.recalled(now);
    turned(called, there.clone().checking(checks), catalog)
}

/// What `drop` drops with the domain `name`, by what `catalog` has.
pub(super) fn dropped(
    name: Name,
    drop: &Dropped,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    if catalog.enumerated(&name).is_some() {
        return Err(Undeclared::Unlike(name, Sort::Domain, Sort::Type).into());
    }
    Ok(types::dropped(name, drop))
}

/// The domain of `catalog` that is called `name`, whatever the case of its ASCII letters.
fn found<'c>(name: &Name, catalog: &'c Catalog) -> Result<(&'c Name, &'c Domain), Undeclared> {
    let there = catalog.domains().get(name);
    there.ok_or_else(|| Undeclared::NoType(name.clone()))
}

/// What makes `domain` of the one of `catalog` called `name`.
fn turned(name: &Name, domain: Domain, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let relabelling = Relabelling::confine(name.clone(), domain);
    // Its rules are to be read as a column has them, before any goes by them.
    if let Ok(after) = relabelling.begun(catalog) {
        let _under = under(&after, name, PropertyId::new(0))?;
    }
    Ok(TableChange::Relabel(relabelling))
}

/// What takes the `rule` of the domain `called` away by what `catalog` has; `None` when it
/// has no such one.
pub(super) fn unruled(called: &Name, rule: &Name, catalog: &Catalog) -> Option<Relabelling> {
    let (called, there) = found(called, catalog).ok()?;
    let mut checks = there.checks().to_vec();
    checks.retain(|check| check.name() != rule);
    let domain = there.clone().checking(checks);
    // What the others say holds as it did.
    Some(Relabelling::confine(called.clone(), domain))
}

/// `domain`, which is called `called`, with `check` as well.
fn ruled(
    domain: Domain,
    called: &Name,
    check: &DomainCheck,
    catalog: &Catalog,
) -> Result<Domain, Unmade> {
    let mut checks = domain.checks().to_vec();
    let is_taken = |name: &Name| checks.iter().any(|there| there.name() == name);
    let own = if let Some(own) = check.name() {
        name(own)?
    } else {
        free(&[plain(called, catalog).as_str(), "check"], is_taken)?
    };
    if is_taken(&own) {
        return Err(Undeclared::KeyExists(own).into());
    }
    // The clause of any column says what types it names.
    let clause = of_columns(check.holds(), |_| Ok(PropertyId::new(0)))?;
    let types = clause.types().to_vec();
    let written = check.holds().written().to_owned();
    let calls = functions::called(&written, catalog);
    checks.push(Check::new(own, written, types).calling(calls));
    Ok(domain.checking(checks))
}

/// The default `value` of the columns of `domain`.
fn preset(
    domain: &Domain,
    value: Option<&ColumnDefault>,
    catalog: &Catalog,
) -> Result<Option<Preset>, Unmade> {
    let counts = || refused("a default of a domain that is a number of a sequence");
    let own = || Err(counts().into());
    let preset = value.map_or(Ok(None), |value| {
        column::default(value, domain.kind(), own, catalog)
    })?;
    match preset {
        Some(Preset::Number { .. } | Preset::Next(_) | Preset::Computed(_)) => Err(counts().into()),
        kept @ (None | Some(Preset::Source(..) | Preset::Uuid(_))) => Ok(kept),
    }
}

/// Whether there is a value wherever there is one of a domain that is declared so.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
const fn need(nullability: Nullability) -> Need {
    match nullability {
        Nullability::NotNull => Need::Required,
        _ => Need::Optional,
    }
}
