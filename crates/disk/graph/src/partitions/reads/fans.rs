//! What the edges of many vertices lead to, all of it in one list.

use crate::id::GlobalVertexId;

/// The other ends of the edges of some vertices, those of the first of them
/// before those of the next: a list for all, where one for each would ask
/// for memory as often as there are vertices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fans {
    others: Vec<GlobalVertexId>,
    /// Where the ends of each vertex end.
    until: Vec<usize>,
}

impl Fans {
    /// None yet, of `vertices` vertices.
    #[must_use]
    pub fn of(vertices: usize) -> Self {
        Self {
            others: Vec::with_capacity(vertices),
            until: Vec::with_capacity(vertices),
        }
    }

    /// Adds the `others` of the next vertex.
    pub fn push(&mut self, others: impl IntoIterator<Item = GlobalVertexId>) {
        self.others.extend(others);
        self.until.push(self.others.len());
    }

    /// As [`Self::push`], unless one of them is an error.
    ///
    /// # Errors
    ///
    /// The first that is one: what was added is good for nothing then.
    pub(crate) fn try_push<E>(
        &mut self,
        others: impl IntoIterator<Item = Result<GlobalVertexId, E>>,
    ) -> Result<(), E> {
        for other in others {
            self.others.push(other?);
        }
        self.until.push(self.others.len());
        Ok(())
    }

    /// The other ends, one vertex's after another's.
    #[must_use]
    pub fn others(&self) -> &[GlobalVertexId] {
        &self.others
    }

    /// The other ends of the vertex at `place`, none if there is no such.
    #[must_use]
    pub fn at(&self, place: usize) -> &[GlobalVertexId] {
        let before = place.checked_sub(1).and_then(|last| self.until.get(last));
        let from = before.copied().unwrap_or_default();
        let until = self.until.get(place).copied().unwrap_or_default();
        self.others.get(from..until).unwrap_or_default()
    }

    /// The other ends of each vertex.
    pub fn each(&self) -> impl Iterator<Item = &[GlobalVertexId]> {
        (0..self.until.len()).map(|place| self.at(place))
    }
}

#[cfg(test)]
mod tests {
    use super::Fans;
    use crate::id::GlobalVertexId;

    #[test]
    fn each_vertex_has_its_own_ends() {
        let ends = [vec![1, 2], vec![], vec![3]];
        let ends = ends.map(|bits| bits.into_iter().map(GlobalVertexId::from_bits));
        let ends = ends.map(|ends| ends.collect::<Option<Vec<_>>>().unwrap());
        let mut fans = Fans::of(3);
        for some in &ends {
            fans.push(some.iter().copied());
        }
        assert_eq!(fans.each().collect::<Vec<_>>(), ends);
        assert_eq!(fans.others(), ends.concat());
        assert_eq!(fans.at(3), [], "there are three");
        let mut tried = Fans::of(3);
        for some in &ends {
            assert_eq!(
                tried.try_push(some.iter().copied().map(Ok::<_, ()>)),
                Ok(())
            );
        }
        assert_eq!(tried, fans);
        assert_eq!(tried.try_push([Err(7)]), Err(7));
    }
}
