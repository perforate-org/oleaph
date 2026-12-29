//! Why someone sees something, or does not.

use oleaph_crypto::Principal;
use oleaph_gql::{Allowed, Extent, Permit, Requirement, Right, Selected};
use oleaph_grants::{Grants, asked_by};
use oleaph_system::granted;

use super::element::{Element, Kind, Set};

/// What is to be explained of an element.
#[derive(Debug, Clone, Copy)]
pub(super) enum Of<'n> {
    /// That it is seen.
    There,
    /// That what it has under this property is.
    Property(&'n str),
}

/// Whether someone sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Seen,
    Hidden,
}

impl From<bool> for Verdict {
    fn from(is_seen: bool) -> Self {
        if is_seen { Self::Seen } else { Self::Hidden }
    }
}

/// One of the things that a permit asks of an element, and of which it is so.
#[derive(Debug)]
pub(super) struct Need {
    requirement: Requirement,
    allowed: Allowed,
    met: Set,
}

impl Need {
    /// What lets one see all of which it is so.
    pub(super) const fn allowed(&self) -> &Allowed {
        &self.allowed
    }

    /// The same as a permit, where whoever asks is who that says.
    pub(super) const fn permit(&self) -> &Permit {
        self.requirement.permit()
    }

    /// It is so of `met`.
    pub(super) fn meet(&mut self, met: Set) {
        self.met = met;
    }
}

/// A permit that someone has to see or to read something.
#[derive(Debug)]
pub(super) struct Granted {
    /// The statement that gave it.
    says: String,
    permit: Permit,
    needs: Vec<Need>,
}

/// Those that `reader` has by `grants`, or someone who did not sign.
pub(super) fn each(grants: &Grants, reader: Option<&Principal>) -> Vec<Granted> {
    let each = grants.each().into_iter().flatten();
    let own = each.filter(|(to, _)| to.is_none() || *to == reader);
    let permits = own.flat_map(|(to, allowed)| {
        let to = to.map(ToString::to_string);
        allowed.iter().map(move |permit| (to.clone(), permit))
    });
    let shows = permits.filter(|(_, permit)| {
        matches!(
            permit.right(),
            Right::See | Right::Read(_) | Right::Select(_)
        )
    });
    let granted = shows.map(|(to, permit)| Granted {
        says: granted(permit, to.as_deref()),
        permit: permit.clone(),
        needs: needs(permit, reader),
    });
    granted.collect()
}

fn needs(permit: &Permit, reader: Option<&Principal>) -> Vec<Need> {
    let requirements = Requirement::of(permit).into_iter();
    let needs = requirements.map(|requirement| {
        let allowed = Allowed::from_iter([requirement.permit().clone()]);
        let allowed = match reader {
            None => allowed,
            Some(reader) => asked_by(&allowed, reader).into_owned(),
        };
        Need {
            requirement,
            allowed,
            met: Set::default(),
        }
    });
    needs.collect()
}

impl Granted {
    /// The statement that gave it.
    pub(super) fn says(&self) -> &str {
        &self.says
    }

    /// What it asks.
    pub(super) fn needs(&mut self) -> &mut [Need] {
        &mut self.needs
    }

    /// What it is of.
    pub(super) const fn of(&self) -> Kind {
        match self.permit.of() {
            Selected::AllNodes | Selected::Nodes(_) => Kind::Node,
            Selected::AllEdges | Selected::Edges(_) => Kind::Edge,
        }
    }

    /// The label of what it is of, if it is of one label alone.
    pub(super) fn label(&self) -> Option<&str> {
        match self.permit.of() {
            Selected::Nodes(label) | Selected::Edges(label) => Some(label.as_str()),
            Selected::AllNodes | Selected::AllEdges => None,
        }
    }

    /// Whether it is of such as `element`.
    pub(super) fn is_of(&self, element: &Element) -> bool {
        let carries = |label: &str| element.labels().iter().any(|own| own == label);
        self.of() == element.kind() && self.label().is_none_or(carries)
    }

    /// Whether it may let `what` of `element` be seen.
    fn is_about(&self, element: &Element, what: Of<'_>) -> bool {
        let lets = match (what, self.permit.right()) {
            (Of::There, Right::See | Right::Select(_)) => true,
            (Of::Property(property), Right::Read(extent) | Right::Select(extent)) => match extent {
                Extent::All => true,
                Extent::Property(own) => own.as_str() == property,
            },
            _ => false,
        };
        lets && self.is_of(element)
    }

    /// Those of its needs that are not met by `element`, each as it is told.
    fn unmet(&self, element: &Element) -> Vec<String> {
        let unmet = self.needs.iter().filter(|need| !need.met.has(element));
        let told = unmet.map(|need| {
            let property = need.requirement.property();
            let found = property.and_then(|property| element.get(property.as_str()));
            need.requirement.unmet(found)
        });
        told.collect()
    }
}

/// Why `what` of `element` is as `verdict` says, by what was `granted`, where
/// they see `labels` of its labels.
pub(super) fn because(
    granted: &[Granted],
    (element, labels): (&Element, &[String]),
    (what, verdict): (Of<'_>, Verdict),
) -> Vec<String> {
    let about = granted.iter().filter(|one| one.is_about(element, what));
    let is_hidden = |label: &str| labels.iter().all(|seen| seen != label);
    let told = about.filter_map(|one| {
        let mut unmet = one.unmet(element);
        if let Some(label) = one.label().filter(|label| is_hidden(label))
            && matches!(what, Of::Property(_))
        {
            unmet.push(format!("they do not see that it is {label}"));
        }
        match verdict {
            Verdict::Seen => unmet.is_empty().then(|| one.says.clone()),
            Verdict::Hidden if unmet.is_empty() => {
                // The columns that a condition on an edge shows do not add up.
                let property = matches!(what, Of::Property(_));
                property.then(|| format!("{}: another shows such edges without it", one.says))
            }
            Verdict::Hidden => Some(format!("{}: {}", one.says, unmet.join(", "))),
        }
    });
    let told: Vec<_> = told.collect();
    if told.is_empty() && verdict == Verdict::Hidden {
        let is_there = granted.iter().any(|one| one.is_about(element, what));
        return if is_there {
            Vec::new()
        } else {
            vec![missing(element, what)]
        };
    }
    told
}

/// That nobody granted `what` of `element`.
fn missing(element: &Element, what: Of<'_>) -> String {
    let kind = match element.kind() {
        Kind::Node => "a node",
        Kind::Edge => "an edge",
    };
    let kind = match element.labels() {
        [] => format!("{kind} without a label"),
        labels => format!("{kind} of {}", labels.join(", ")),
    };
    match what {
        Of::There => format!("no GRANT shows them {kind}"),
        Of::Property(property) => format!("no GRANT lets them read {property} of {kind}"),
    }
}
