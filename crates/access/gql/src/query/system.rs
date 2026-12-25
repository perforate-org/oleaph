//! A query of the system's tables, whose rows are made while it runs.

mod held;

use std::convert::Infallible;
use std::sync::Arc;

use self::held::Held;
use super::Found;
use super::answer::{Answer, Answered};
use crate::catalog::system::{Lore, System};
use crate::plan::Plan;
use crate::run::{Broken, Run};

/// A query of the system's tables, which can run once someone knows what is in
/// them. It reads no graph.
#[derive(Debug)]
pub struct SystemQuery(Plan);

impl SystemQuery {
    /// The one that `plan` is, by the names of the [`System`].
    pub(crate) const fn new(plan: Plan) -> Self {
        Self(plan)
    }

    /// Its answer, by what `lore` knows.
    ///
    /// # Errors
    ///
    /// [`Broken`], though never because something was not read.
    pub async fn answer(&self, lore: Arc<dyn Lore>) -> Result<Answer, Broken<Infallible>> {
        let graph = Held::new(Arc::clone(&lore));
        let mut found = Found::of(&self.0, Run::of_system(&graph, lore)).await?;
        match found.answer(System::get().catalog()).await? {
            Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
        }
    }
}
