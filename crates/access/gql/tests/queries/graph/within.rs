//! Statements over a graph held in memory, one after another before anything
//! of it is changed, some of which say what there may be: as a transaction
//! takes them.

use std::collections::BTreeMap;

use leaph_sql::Session;
use oleaph_gql::{
    Answer, Answered, Carriers, Catalog, Definition, Dependents, Draft, Edit, Finds, IndexChange,
    IndexExtent, Key, Name, Named, Parsed, Path, Phase, Piece, Refused, Rows, TableChange, Text,
    Timing, Unfit, Whereabouts, Written, taught, triggered, untaught, untriggered,
};

use super::defined::{numbered, occasion, since};
use super::edited::{changed, now};
use super::{Failed, Held};

/// What was asked so far of a graph that is as it was.
struct Within<'h> {
    held: &'h Held,
    catalog: Catalog,
    written: Written,
}

/// Carries out `texts` at once, those that match something in GQL and the
/// others in SQL: what each query answers. When one
/// fails, the graph is as it was.
pub(super) fn within(held: &mut Held, texts: &[&str]) -> Result<Vec<Answer>, Failed> {
    let mut within = Within {
        held: &*held,
        catalog: held.catalog.clone(),
        written: Draft::of(&*held, &held.catalog).into_written(),
    };
    let mut answers = Vec::new();
    for text in texts {
        if let Ok(Some(Session::Constraints { named, checked })) = Session::of(text) {
            within.heed(&Timing::new(named, Path::default(), checked))?;
            continue;
        }
        let text = if text.starts_with("MATCH") {
            Text::gql(*text)
        } else {
            Text::sql(*text)
        };
        match Parsed::of(&text) {
            Err(Unfit::Defining(defining)) => {
                let definition = Definition::of(&defining, &within.catalog).map_err(Unfit::from)?;
                within.define(&definition)?;
            }
            parsed => answers.push(within.ask(&parsed?)?),
        }
    }
    let changes = now(within.draft().conclude())?;
    let mut before = held.clone();
    before.catalog = within.catalog;
    let (after, _, kept) = changed(&before, &changes);
    kept?;
    *held = after;
    held.mark = held.catalog.mark();
    Ok(answers)
}

impl Within<'_> {
    fn heed(&mut self, timing: &Timing) -> Result<(), Failed> {
        let timed = timing.among(&self.catalog);
        let mut draft = self.draft();
        now(draft.heed(&timed.map_err(Refused::Untimed).map_err(Unfit::from)?))?;
        self.written = draft.into_written();
        Ok(())
    }

    fn learn(&mut self, names: &[Named]) {
        self.catalog = self.catalog.learn(names).unwrap();
    }

    fn ask(&mut self, parsed: &Parsed) -> Result<Answer, Failed> {
        let none = BTreeMap::new();
        let edit = match Edit::new(parsed, &self.catalog, &none) {
            Err(Unfit::Refused(Refused::Unlearned(names))) => {
                self.learn(&names);
                Edit::new(parsed, &self.catalog, &none)
            }
            edit => edit,
        }?;
        let mut edited = now(self.draft().run(&edit))?;
        let answer = match now(edited.answer(&self.catalog))? {
            Answered::Named(answer) => answer.placed(&BTreeMap::new()),
            Answered::Numbered(_) => return Err(Failed::Nameless),
        };
        self.written = edited.into_draft().into_written();
        Ok(answer)
    }

    fn define(&mut self, definition: &Definition) -> Result<(), Failed> {
        let names = definition.names().map_err(Unfit::from)?;
        self.learn(&names);
        definition
            .pieces()
            .try_for_each(|piece| self.change(&piece))
    }

    fn change(&mut self, piece: &Piece<'_>) -> Result<(), Failed> {
        match piece.change(&self.catalog)? {
            TableChange::Make(rows, table, _) => {
                self.catalog = self.catalog.declare(rows, &table)?;
                self.settle(rows, table.keys())
            }
            TableChange::Widen(rows, column, more, _) => {
                self.catalog = self.catalog.widen(rows, (&column, &occasion()), &more)?;
                self.settle(rows, &more.keys)
            }
            TableChange::Refer(rows, reference) => {
                self.catalog = self.catalog.refer(rows, &reference)?;
                self.settle(rows, &[])
            }
            TableChange::Unbind(rows, name, _, _) => {
                self.catalog = self.catalog.unbind(rows, &name)?;
                Ok(())
            }
            TableChange::Drop(rows, dependents, _) => self.drop(rows, dependents),
            TableChange::Index(IndexChange::Make {
                name,
                of,
                by,
                beside,
                only,
                finds,
                ..
            }) => {
                let (of, by) = numbered(&self.catalog, &of, (&by, &beside));
                self.index(&name, (of, IndexExtent::from(by).only(only)), finds)
            }
            TableChange::Show(name, view, instead) => {
                self.catalog = self.catalog.show(&name, &view, instead)?;
                Ok(())
            }
            TableChange::Unshow(name, ..) => {
                self.catalog = self.catalog.unshow(&name)?;
                Ok(())
            }
            TableChange::Teach(callee, function, instead) => {
                self.catalog = taught(&self.catalog, (&callee, &function), instead)?;
                Ok(())
            }
            TableChange::Unteach(callee, ..) => {
                self.catalog = untaught(&self.catalog, &callee)?;
                Ok(())
            }
            TableChange::Trigger(rows, trigger, instead) => {
                self.catalog = triggered(&self.catalog, (rows, &trigger), instead)?;
                Ok(())
            }
            TableChange::Untrigger(rows, name, ..) => {
                self.catalog = untriggered(&self.catalog, rows, &name)?;
                Ok(())
            }
            TableChange::Enumerate(name, labels) => {
                self.catalog = self.catalog.enumerate(&name, &labels)?;
                Ok(())
            }
            TableChange::Confine(name, domain) => {
                self.catalog = self.catalog.confine(&name, &domain)?;
                Ok(())
            }
            TableChange::Relabel(_)
            | TableChange::Rename(_)
            | TableChange::House(..)
            | TableChange::Unhouse(..)
            | TableChange::Empty(..)
            | TableChange::Fill(..)
            | TableChange::Blank(..)
            | TableChange::Unenumerate(..)
            | TableChange::Count(..)
            | TableChange::Own(..)
            | TableChange::Restart(..)
            | TableChange::Recount(..)
            | TableChange::Remark(..)
            | TableChange::Uncount(..)
            | TableChange::Narrow(..)
            | TableChange::Alter(..)
            | TableChange::Require(..)
            | TableChange::Prove(..)
            | TableChange::Adopt(..)
            | TableChange::Bind(..)
            | TableChange::Index(IndexChange::Drop { .. })
            | TableChange::Astray(..) => Err(Failed::Undefined),
        }
    }

    fn drop(&mut self, rows: Rows, dependents: Dependents) -> Result<(), Failed> {
        self.catalog = self.catalog.leave(rows)?;
        let extent = self.extent(rows);
        let mut draft = self.draft();
        now(draft.empty(&BTreeMap::from([(rows, extent)]), dependents))?;
        self.written = draft.into_written();
        self.catalog = self.catalog.undeclare(rows, since(&self.catalog, rows))?;
        Ok(())
    }

    /// Has the table of `rows` hold, whose `keys` are new.
    fn settle(&mut self, rows: Rows, keys: &[Key]) -> Result<(), Failed> {
        for key in keys {
            self.index(
                key.name(),
                (rows.carriers(), key.by().clone()),
                key.sharing(),
            )?;
        }
        while let Some((names, reference)) = self.unserved() {
            let (catalog, id) = self.catalog.serve(names, &reference)?;
            self.catalog = catalog;
            self.fill(names.carriers(), id)?;
        }
        let extent = self.extent(rows);
        let mut draft = self.draft();
        let _greatest = now(draft.adapt((&self.catalog, rows), extent))?;
        self.written = draft.into_written();
        self.catalog = self.catalog.settle(rows, since(&self.catalog, rows))?;
        Ok(())
    }

    fn unserved(&self) -> Option<(Rows, oleaph_gql::Reference)> {
        let unserved = self.catalog.unserved().into_iter().next();
        unserved.map(|(rows, reference)| (rows, reference.clone()))
    }

    fn index(
        &mut self,
        name: &Name,
        (of, extent): (Carriers, impl Into<IndexExtent>),
        finds: impl Into<Finds>,
    ) -> Result<(), Failed> {
        let (catalog, id) = self.catalog.index(name, (of, extent), finds)?;
        self.catalog = catalog;
        self.fill(of, id)
    }

    /// Has the new index `id` of what `of` carry hold all of it.
    fn fill(&mut self, of: Carriers, id: oleaph_gql::IndexId) -> Result<(), Failed> {
        let extent = self.extent(Rows::under(of));
        let mut draft = self.draft();
        now(draft.fill((id, of), extent))?;
        self.written = draft.into_written();
        self.catalog = self.catalog.advance(id, Phase::Ready)?;
        Ok(())
    }

    /// Where what has the label of `rows` may be.
    fn extent(&self, rows: Rows) -> Whereabouts {
        if self.held.catalog.has(rows) {
            Whereabouts::Graph
        } else {
            Whereabouts::Written
        }
    }

    fn draft(&self) -> Draft<'_, Held> {
        Draft::resumed(self.held, self.written.clone()).by(&self.catalog)
    }
}
