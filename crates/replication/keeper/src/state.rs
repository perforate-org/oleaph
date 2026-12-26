//! What a copy holds at a moment, gathered from its pages.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_client::ChunkName;
use oleaph_objects::{Moment, ObjectKey};

use crate::name::PageName;
use crate::page::Identity;
use crate::page::{Object, Page, Placement};

/// The objects of a bucket, by key.
pub(crate) type Objects = BTreeMap<ObjectKey, Arc<Object>>;

/// What a bucket held at a moment, and where its chunks lie at a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct State {
    pub of: Identity,
    pub through: Moment,
    pub objects: Objects,
    /// Where the objects' chunks lie, and maybe others.
    pub placed: BTreeMap<ChunkName, Placement>,
    /// The objects whose bodies could not be read.
    pub lacking: BTreeSet<ObjectKey>,
}

impl State {
    /// What `page` says, after `before`, what its parent said.
    pub(crate) fn after(before: Option<Self>, page: Page) -> Self {
        let (mut objects, mut placed) = before
            .map(|before| (before.objects, before.placed))
            .unwrap_or_default();
        for (key, object) in page.objects {
            let _before = match object {
                Some(object) => objects.insert(key, object),
                None => objects.remove(&key),
            };
        }
        placed.extend(page.placed);
        Self {
            of: page.of,
            through: page.through,
            objects,
            placed,
            lacking: page.lacking.into_iter().collect(),
        }
    }

    /// The page that says it all.
    pub(crate) fn whole(&self) -> Page {
        let objects = self.objects.iter();
        self.page(
            None,
            objects
                .map(|(key, object)| (key.clone(), Some(Arc::clone(object))))
                .collect(),
            self.placed
                .iter()
                .map(|(chunk, at)| (*chunk, *at))
                .collect(),
        )
    }

    /// The page that says what changed since `before`, which `parent` says.
    pub(crate) fn since(&self, parent: PageName, before: &Self) -> Page {
        let changed = self
            .objects
            .iter()
            .filter(|(key, object)| before.objects.get(*key) != Some(*object))
            .map(|(key, object)| (key.clone(), Some(Arc::clone(object))));
        let gone = before
            .objects
            .keys()
            .filter(|key| !self.objects.contains_key(*key))
            .map(|key| (key.clone(), None));
        let placed = self
            .placed
            .iter()
            .filter(|(chunk, at)| before.placed.get(*chunk) != Some(*at))
            .map(|(chunk, at)| (*chunk, *at));
        self.page(
            Some(parent),
            changed.chain(gone).collect(),
            placed.collect(),
        )
    }

    fn page(
        &self,
        parent: Option<PageName>,
        objects: Vec<(ObjectKey, Option<Arc<Object>>)>,
        placed: Vec<(ChunkName, Placement)>,
    ) -> Page {
        Page {
            of: self.of.clone(),
            through: self.through,
            parent,
            objects,
            placed,
            lacking: self.lacking.iter().cloned().collect(),
        }
    }

    /// How many bytes the bodies of the objects hold.
    pub(crate) fn bytes(&self) -> u64 {
        let sizes = self.objects.values().map(|object| object.size);
        sizes.fold(0, u64::saturating_add)
    }
}
