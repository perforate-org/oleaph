//! The plans that a text came to last, by the catalogs that they are for.
//!
//! What a text in SQL means is for the tables that there are to say, and so is what
//! an `INSERT … ON CONFLICT` does. A plan holds as long as nothing changes of the
//! catalog that it was made by, and the values of parameters have no part in it. That is
//! most of what a short query costs, and every partition that rows of one are handed on to
//! makes the same plan again.

use std::iter;
use std::sync::{Arc, PoisonError, RwLock};

use crate::catalog::Catalog;

/// The most plans that are kept of a text. Many spaces may be asked the same, and
/// few of them are alike.
const MOST: usize = 8;

/// A plan, and the catalog that it is for.
type Made<P> = (Catalog, Arc<P>);

/// Plans of one text, the last one first.
#[derive(Debug)]
pub(in crate::parsed) struct Plans<P>(RwLock<Vec<Made<P>>>);

impl<P> Default for Plans<P> {
    fn default() -> Self {
        Self(RwLock::default())
    }
}

impl<P> Plans<P> {
    /// The plan by `catalog`, which `make` makes if there is none yet.
    pub(in crate::parsed) fn by<E>(
        &self,
        catalog: &Catalog,
        make: impl FnOnce() -> Result<P, E>,
    ) -> Result<Arc<P>, E> {
        if let Some(plan) = self.find(catalog, |_| true) {
            return Ok(plan);
        }
        let plan = Arc::new(make()?);
        self.keep(catalog, &plan);
        Ok(plan)
    }

    /// The last plan by `catalog` that `fits`, if there is one.
    pub(in crate::parsed) fn find(
        &self,
        catalog: &Catalog,
        fits: impl Fn(&P) -> bool,
    ) -> Option<Arc<P>> {
        let fits = |(of, plan): &&Made<P>| of == catalog && fits(plan);
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(fits)
            .map(|(_, plan)| Arc::clone(plan))
    }

    /// Keeps `plan`, which is by `catalog`.
    pub(in crate::parsed) fn keep(&self, catalog: &Catalog, plan: &Arc<P>) {
        let first = (catalog.clone(), Arc::clone(plan));
        let mut kept = self.0.write().unwrap_or_else(PoisonError::into_inner);
        // One that somebody else made by now is there twice, until it is forgotten.
        let all = iter::once(first).chain(kept.iter().cloned()).take(MOST);
        *kept = all.collect();
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::{MOST, Plans};
    use crate::catalog::Catalog;
    use crate::catalog::table::alteration::tests::done;

    /// A catalog in which the table `name` was made.
    fn with(name: &str) -> Catalog {
        done(
            &Catalog::default(),
            &format!("CREATE TABLE {name} (id INTEGER)"),
        )
        .0
    }

    #[test]
    fn a_plan_is_made_once_for_each_catalog() {
        let plans = Plans::default();
        let by = |catalog: &Catalog, plan: usize| {
            *plans.by(catalog, || Ok::<_, Infallible>(plan)).unwrap()
        };
        let [person, city] = [with("person"), with("city")];
        assert_eq!(by(&person, 1), 1);
        assert_eq!(by(&person, 2), 1);
        assert_eq!(by(&city, 3), 3);
        // One that says the same is as good.
        assert_eq!(by(&with("person"), 4), 1);
        for nth in 1..MOST {
            assert_eq!(by(&with(&format!("t{nth}")), 5), 5);
        }
        assert_eq!(by(&city, 6), 3);
        assert_eq!(by(&person, 7), 7, "it was made longest ago");
    }

    #[test]
    fn what_has_no_plan_is_asked_again() {
        let plans = Plans::default();
        let catalog = Catalog::default();
        assert_eq!(plans.by(&catalog, || Err("no")), Err("no"));
        assert_eq!(plans.by(&catalog, || Ok::<_, &str>(1)).as_deref(), Ok(&1));
    }
}
