//! The structures an app makes of those there are.

use std::marker::PhantomData;

use oleaph_data::Malformed;

use crate::error::Error;
use crate::kept::data::changes::sealed::Sealed;
use crate::kept::data::changes::{Changes, Changing};
use crate::kept::data::migrations::{Migrations, Visited};
use crate::kept::scope::Scope;

/// A structure an app makes of maps, sets and cells, all in one scope.
///
/// ```
/// use oleaph_procedure::{Error, Map, Scope, Structure, Update};
///
/// /// Players, best first.
/// struct Ranking {
///     scores: Map<String, u64>,
///     order: Map<(u64, String), ()>,
/// }
///
/// impl Structure for Ranking {
///     const KIND: &'static str = "ranking";
///
///     fn within(scope: &Scope) -> Self {
///         Self {
///             scores: scope.map("scores"),
///             order: scope.map("order"),
///         }
///     }
/// }
///
/// impl Ranking {
///     fn set(&self, update: &mut Update<'_>, name: String, score: u64) -> Result<(), Error> {
///         if let Some(old) = update.put(&self.scores, &name, &score)? {
///             update.remove(&self.order, &(old, name.clone()))?;
///         }
///         update.put(&self.order, &(score, name), &())?;
///         Ok(())
///     }
/// }
///
/// // The ranking of each room.
/// let ranking = Ranking::over(Scope::named("game").of("lobby"));
/// ```
pub trait Structure: Sized {
    /// What it is. Structures of different kinds over one scope share no key,
    /// so change it when the parts come to mean something else.
    const KIND: &'static str;

    /// Which version of the type it is: one more with each change of the parts.
    ///
    /// The type numbers its versions by itself, and an app its changes. So the app
    /// says with [`Scope::upgrade`] which of its changes brings a structure to
    /// which version, and [`Scope::number`] tells that here:
    ///
    /// ```
    /// use oleaph_procedure::{Map, Migrations, Scope, Structure};
    ///
    /// /// How long each waits, in seconds and since the version 2 in milliseconds.
    /// struct Waits(Map<String, u64>);
    ///
    /// impl Structure for Waits {
    ///     const KIND: &'static str = "waits";
    ///     const VERSION: u32 = 2;
    ///
    ///     fn within(scope: &Scope) -> Self {
    ///         let waits = scope.map("waits");
    ///         Self(waits.change(scope.number(2), |s: u64| s * 1000, |ms| ms / 1000))
    ///     }
    ///
    ///     fn migrations(&self, _scope: &Scope, all: Migrations) -> Migrations {
    ///         all.of(&self.0)
    ///     }
    /// }
    ///
    /// // In the app, whose fifth change this is:
    /// fn queue() -> Scope {
    ///     Scope::named("queue").upgrade(5, 2)
    /// }
    ///
    /// fn migrations() -> Migrations {
    ///     Migrations::new().of(&Waits::every(&queue()))
    /// }
    /// # assert!(!format!("{:?}", migrations()).contains("Some("));
    /// ```
    const VERSION: u32 = 1;

    /// The structure whose parts lie in `scope`, which is its own.
    #[must_use]
    fn within(scope: &Scope) -> Self;

    /// The structure over `scope`.
    #[must_use]
    fn over(scope: Scope) -> Self {
        Self::within(&scope.kind(Self::KIND))
    }

    /// `all`, and the changes of what its parts keep: of each that changed in a
    /// version of the type, and of the structures within it that did. `scope` is
    /// that of [`within`](Self::within).
    #[must_use]
    fn migrations(&self, _scope: &Scope, all: Migrations) -> Migrations {
        all
    }

    /// The structures over `scope` in every plot, and for every key that the scope
    /// is split by: what [`Migrations::of`] is to be given for them.
    ///
    /// The type is to be of the version that [`Scope::upgrade`] says last.
    #[must_use]
    fn every(scope: &Scope) -> Structures<Self> {
        Structures {
            scope: scope.clone(),
            of: PhantomData,
        }
    }

    /// The structure that `visited` is of, where its
    /// [`migrations`](Self::migrations) say what is done with that: what is
    /// written there is of the same room, and in the same plot.
    ///
    /// # Errors
    ///
    /// When it is of no such structure.
    fn holding<K, V>(visited: &Visited<'_, K, V>) -> Result<Self, Error> {
        let scope = visited.within().filter(|scope| scope.is_of(Self::KIND));
        Ok(scope.map(Self::within).ok_or(Malformed::Outside)?)
    }
}

/// The structures of a type that lie in a scope: see [`Structure::every`].
#[derive(Debug, Clone)]
pub struct Structures<S> {
    scope: Scope,
    of: PhantomData<fn() -> S>,
}

impl<S> Sealed for Structures<S> {}

impl<S: Structure> Changing for Structures<S> {
    fn __told(&self, mut all: Changes) -> Changes {
        if let Some(wrong) = self.scope.wrong(S::VERSION) {
            let kind = S::KIND;
            all = all.wrong(format!(
                "the scope of a structure of the kind {kind}: {wrong}"
            ));
        }
        let own = self.scope.kind(S::KIND).unsplit();
        Migrations::within(all, &own, |scope, all| {
            S::within(scope).migrations(scope, all)
        })
    }
}

#[cfg(test)]
mod tests;
