//! A query of the system's tables, whose rows are made while it runs.

mod held;

use std::convert::Infallible;
use std::sync::Arc;

use self::held::Held;
use super::Found;
use super::answer::{Answer, Answered};
use crate::catalog::system::{Lore, names};
use crate::plan::SystemQuery;
use crate::run::{Broken, Run};

/// The answer to `query`, by what `lore` knows.
///
/// # Errors
///
/// [`Broken`], though never because something was not read.
pub async fn tell(query: &SystemQuery, lore: Arc<dyn Lore>) -> Result<Answer, Broken<Infallible>> {
    let graph = Held::new(Arc::clone(&lore));
    let run = Run::of_system(&graph, lore);
    let mut found = Found::of(query.plan(), query.columns(), run).await?;
    match found.answer(names()).await? {
        Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
    }
}
