//! Who sees what of a space's graph: the permits that `GRANT` gives and
//! `REVOKE` takes back, and how they lie in the space.
//!
//! A query is answered by them wherever it runs: beside a client, or in the
//! call of an app.

use std::borrow::Cow;
use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{InvalidPrincipal, Principal};
use oleaph_gql::{Allowed, Granting, Permit, Recall, Value, Whom};

/// Why a `GRANT` or a `REVOKE` changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Mistaken {
    /// It names no principal.
    #[error("{0:?} is no principal: {1}")]
    Nobody(String, InvalidPrincipal),
    /// It takes back what was not given, in these words.
    #[error("nothing to take back: no such permit was given to them")]
    Unheld,
}

/// Who sees what of the graph of a space.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants(
    /// `None` when nobody ever said: whoever may read the space sees all
    /// of it.
    Option<Said>,
);

/// What somebody said of it: whoever asks sees that and nothing else, also
/// once all of it is taken back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Said {
    /// What everyone sees.
    everyone: Allowed,
    /// What these see besides, none of them nothing.
    each: BTreeMap<Principal, Allowed>,
}

impl Grants {
    /// Those that a space keeps as `held`.
    ///
    /// # Errors
    ///
    /// When it keeps no grants there.
    pub fn decode(held: Option<&[u8]>) -> Result<Self, DecodeError> {
        let Some(held) = held else {
            return Ok(Self(None));
        };
        let mut reader = Reader::new(held);
        let everyone = Allowed::decode(&mut reader)?;
        let mut each = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let principal = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
            let allowed = Allowed::decode(&mut reader)?;
            let is_next = each
                .last_key_value()
                .is_none_or(|(last, _)| *last < principal);
            if !is_next || allowed.is_empty() {
                return Err(DecodeError::Invalid);
            }
            let _new = each.insert(principal, allowed);
        }
        reader.finish()?;
        Ok(Self(Some(Said { everyone, each })))
    }

    /// Its bytes, `everyone | count u32 | (principal | allowed)*`, the
    /// principals ascending: what [`Self::decode`] takes.
    ///
    /// # Errors
    ///
    /// When there are too many.
    pub fn encode(&self) -> std::io::Result<Option<Vec<u8>>> {
        let Some(Said { everyone, each }) = &self.0 else {
            return Ok(None);
        };
        let mut out = Vec::new();
        everyone.encode(&mut out)?;
        let count = u32::try_from(each.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (principal, allowed) in each {
            put_bytes(&mut out, principal.as_bytes())?;
            allowed.encode(&mut out)?;
        }
        Ok(Some(out))
    }

    /// What was granted to whom, first to everyone; `None` when nobody ever
    /// said.
    #[must_use]
    pub fn each(&self) -> Option<impl Iterator<Item = (Option<&Principal>, &Allowed)>> {
        let Said { everyone, each } = self.0.as_ref()?;
        let each = each.iter().map(|(principal, own)| (Some(principal), own));
        Some(std::iter::once((None, everyone)).chain(each))
    }

    /// What `reader`, who signed, sees, or whoever did not: `None` when that
    /// is all there is. What is for whoever a property says is for `reader`
    /// where that says who they are, as text or in bytes; nobody who did not
    /// sign is that.
    #[must_use]
    pub fn of(&self, reader: Option<&Principal>) -> Option<Cow<'_, Allowed>> {
        let Said { everyone, each } = self.0.as_ref()?;
        let Some(reader) = reader else {
            return Some(Cow::Borrowed(everyone));
        };
        let allowed = each.get(reader).map_or(Cow::Borrowed(everyone), |own| {
            Cow::Owned(everyone.iter().chain(own.iter()).cloned().collect())
        });
        Some(match allowed {
            Cow::Borrowed(allowed) => asked_by(allowed, reader),
            Cow::Owned(allowed) => Cow::Owned(asked_by(&allowed, reader).into_owned()),
        })
    }

    /// These once something is called otherwise, as `recall` says.
    #[must_use]
    pub fn recalled(&self, recall: &Recall) -> Self {
        let said = self.0.as_ref().map(|Said { everyone, each }| {
            let each = each.iter().filter_map(|(principal, allowed)| {
                let allowed = allowed.recalled(recall);
                (!allowed.is_empty()).then_some((*principal, allowed))
            });
            Said {
                everyone: everyone.recalled(recall),
                each: each.collect(),
            }
        });
        Self(said)
    }

    /// These once `granting` is done.
    ///
    /// # Errors
    ///
    /// [`Mistaken`].
    pub fn after(&self, granting: &Granting) -> Result<Self, Mistaken> {
        let Said {
            mut everyone,
            mut each,
        } = self.0.clone().unwrap_or_default();
        match granting {
            Granting::Clear { from, permits } => match principal(from)? {
                None => clear(&mut everyone, permits),
                Some(principal) => {
                    let own = each.entry(principal).or_default();
                    clear(own, permits);
                }
            },
            Granting::Grant { to, permits } => {
                let to = principal(to)?;
                let allowed = to.map_or(&mut everyone, |to| each.entry(to).or_default());
                allowed.extend(permits.iter().cloned());
            }
            Granting::Revoke { from, permits } => match principal(from)? {
                None => withdraw(&mut everyone, permits)?,
                Some(principal) => {
                    let allowed = each.get_mut(&principal).ok_or(Mistaken::Unheld)?;
                    withdraw(allowed, permits)?;
                }
            },
        }
        each.retain(|_principal, allowed| !allowed.is_empty());
        Ok(Self(Some(Said { everyone, each })))
    }
}

/// `allowed` where `reader`, who signed, asks: what it says of whoever asks it
/// says of them.
#[must_use]
pub fn asked_by<'a>(allowed: &'a Allowed, reader: &Principal) -> Cow<'a, Allowed> {
    allowed.asked_by(&[
        Value::Text(reader.to_string()),
        Value::Bytes(reader.as_bytes().to_vec()),
    ])
}

/// Takes back from `allowed` all that `permits` cover, if it is anything.
fn clear(allowed: &mut Allowed, permits: &[Permit]) {
    for permit in permits {
        allowed.clear(permit);
    }
}

/// Takes `permits` back from `allowed`, each of which is to be there.
fn withdraw(allowed: &mut Allowed, permits: &[Permit]) -> Result<(), Mistaken> {
    for permit in permits {
        if !allowed.withdraw(permit) {
            return Err(Mistaken::Unheld);
        }
    }
    Ok(())
}

/// Who `whom` is, unless it is everyone.
///
/// # Errors
///
/// [`Mistaken::Nobody`].
pub fn principal(whom: &Whom) -> Result<Option<Principal>, Mistaken> {
    match whom {
        Whom::Everyone => Ok(None),
        Whom::Principal(text) => match text.parse() {
            Ok(principal) => Ok(Some(principal)),
            Err(error) => Err(Mistaken::Nobody(text.clone(), error)),
        },
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_crypto::Principal;
    use oleaph_gql::{
        Allowed, Extent, Granting, Name, Permit, Proviso, Recall, Right, Selected, Test, Value,
        Whom,
    };

    use super::{Grants, Mistaken};

    fn see() -> Permit {
        Permit::new(Selected::AllNodes, Right::See)
    }

    fn read() -> Permit {
        Permit::new(Selected::AllNodes, Right::Read(Extent::All))
    }

    fn someone(byte: u8) -> Principal {
        Principal::from_bytes(&[byte]).unwrap()
    }

    fn whom(byte: u8) -> Whom {
        Whom::Principal(someone(byte).to_string())
    }

    fn grant(to: Whom, permits: Vec<Permit>) -> Granting {
        Granting::Grant { to, permits }
    }

    fn revoke(from: Whom, permits: Vec<Permit>) -> Granting {
        Granting::Revoke { from, permits }
    }

    /// The grants once each of `all` is done.
    fn after(all: &[Granting]) -> Grants {
        all.iter().fold(Grants::default(), |grants, granting| {
            grants.after(granting).unwrap()
        })
    }

    fn sees(grants: &Grants, reader: Option<u8>) -> Option<Allowed> {
        let reader = reader.map(someone);
        grants.of(reader.as_ref()).map(std::borrow::Cow::into_owned)
    }

    fn allowed(permits: Vec<Permit>) -> Allowed {
        permits.into_iter().collect()
    }

    #[test]
    fn one_sees_what_everyone_does_and_what_is_their_own() {
        assert_eq!(sees(&Grants::default(), Some(1)), None, "all there is");
        let grants = after(&[
            grant(Whom::Everyone, vec![see()]),
            grant(whom(1), vec![read()]),
        ]);
        assert_eq!(sees(&grants, Some(1)), Some(allowed(vec![see(), read()])));
        assert_eq!(sees(&grants, Some(2)), Some(allowed(vec![see()])));
        assert_eq!(sees(&grants, None), Some(allowed(vec![see()])));
        assert!(Grants::default().each().is_none(), "nobody ever said");
        let each: Vec<_> = grants.each().unwrap().collect();
        let (everyone, own) = (allowed(vec![see()]), allowed(vec![read()]));
        assert_eq!(each, [(None, &everyone), (Some(&someone(1)), &own)]);
    }

    #[test]
    fn whoever_is_left_with_nothing_by_another_name_is_not_told_of() {
        let name = |text| Name::new(text).unwrap();
        let of = |label| Permit::new(Selected::Nodes(name(label)), Right::See);
        let grants = after(&[
            grant(whom(1), vec![of("a")]),
            // Of what was called so before.
            grant(whom(2), vec![of("b")]),
        ]);
        let recalled = grants.recalled(&Recall::label(Selected::Nodes(name("a")), name("b")));
        assert_eq!(recalled, after(&[grant(whom(1), vec![of("b")])]));
    }

    #[test]
    fn what_is_for_whoever_a_property_says_is_for_the_one_who_asks() {
        let owner = || Name::new("owner").unwrap();
        let when = |test| {
            let permit = Permit::new(Selected::Nodes(Name::new("Note").unwrap()), Right::See);
            permit
                .when(Proviso::new(vec![test], None).unwrap())
                .unwrap()
        };
        let own = when(Test::asker(owner()));
        let grants = after(&[
            grant(Whom::Everyone, vec![own.clone()]),
            grant(whom(1), vec![read()]),
        ]);
        let told = |reader: &Principal| {
            let names = [
                Value::Text(reader.to_string()),
                Value::Bytes(reader.as_bytes().to_vec()),
            ];
            allowed(vec![own.clone()]).asked_by(&names).into_owned()
        };
        let [one, two] = [1, 2].map(|byte| told(&someone(byte)));
        assert_ne!(one, two);
        assert_eq!(sees(&grants, Some(2)), Some(two));
        let one = one.iter().cloned().chain([read()]).collect();
        assert_eq!(sees(&grants, Some(1)), Some(one));
        assert_eq!(sees(&grants, None), Some(allowed(vec![own.clone()])));
        // It is taken back as it was given.
        let none = grants.after(&revoke(Whom::Everyone, vec![own])).unwrap();
        assert_eq!(sees(&none, Some(2)), Some(allowed(vec![])));
    }

    //= docs/queries.md#permissions
    //# Revoking everything does not open it again: then nobody sees anything.
    #[test]
    fn once_all_is_taken_back_nobody_sees_anything() {
        let grants = after(&[
            grant(whom(1), vec![see(), read()]),
            grant(Whom::Everyone, vec![see()]),
            revoke(whom(1), vec![read()]),
            revoke(Whom::Everyone, vec![see()]),
        ]);
        assert_eq!(sees(&grants, Some(1)), Some(allowed(vec![see()])));
        assert_eq!(sees(&grants, None), Some(allowed(vec![])));
        let none = grants.after(&revoke(whom(1), vec![see()])).unwrap();
        assert_eq!(sees(&none, Some(1)), Some(allowed(vec![])));
        assert_ne!(none, Grants::default());
        let kept = none.encode().unwrap();
        assert_eq!(Grants::decode(kept.as_deref()), Ok(none));
    }

    //= docs/queries.md#permissions
    //# `REVOKE` in GQL takes back exactly what was granted, and fails if there
    //# is no such grant
    #[test]
    fn what_nobody_was_given_is_not_taken_back() {
        let given = after(&[grant(Whom::Everyone, vec![see()])]);
        for (grants, revoke) in [
            (&Grants::default(), revoke(Whom::Everyone, vec![see()])),
            (&given, revoke(Whom::Everyone, vec![see(), read()])),
            (&given, revoke(whom(1), vec![see()])),
        ] {
            let error = grants.after(&revoke).unwrap_err();
            assert!(matches!(error, Mistaken::Unheld), "{revoke:?}: {error}");
        }
    }

    #[test]
    fn what_is_cleared_need_not_be_there() {
        let clear = |from, permits| Granting::Clear { from, permits };
        let given = after(&[
            grant(Whom::Everyone, vec![see(), read()]),
            grant(whom(1), vec![read()]),
        ]);
        let none = given.after(&clear(whom(2), vec![read()])).unwrap();
        assert_eq!(none, given);
        let all = given.after(&clear(Whom::Everyone, vec![read()])).unwrap();
        assert_eq!(sees(&all, None), Some(allowed(vec![see()])));
        assert_eq!(sees(&all, Some(1)), Some(allowed(vec![see(), read()])));
        let own = given.after(&clear(whom(1), vec![read()])).unwrap();
        assert_eq!(
            own,
            after(&[grant(Whom::Everyone, vec![see(), read()])]),
            "nobody is left with nothing"
        );
        // Whoever takes something back means that not all is for everyone.
        let first = Grants::default().after(&clear(Whom::Everyone, vec![read()]));
        assert_eq!(sees(&first.unwrap(), Some(1)), Some(allowed(vec![])));
    }

    #[test]
    fn a_permit_is_for_a_principal() {
        let to = Whom::Principal("someone".to_owned());
        let error = Grants::default().after(&grant(to, vec![see()]));
        assert!(matches!(error, Err(Mistaken::Nobody(..))), "{error:?}");
    }

    #[test]
    fn they_come_back_from_their_bytes_which_are_the_only_ones() {
        let grants = after(&[
            grant(whom(2), vec![see()]),
            grant(whom(1), vec![read()]),
            grant(Whom::Everyone, vec![read()]),
        ]);
        let bytes = grants.encode().unwrap().unwrap();
        assert_eq!(Grants::decode(Some(&bytes)), Ok(grants));
        assert_eq!(Grants::decode(None), Ok(Grants::default()));
        assert_eq!(Grants::default().encode().unwrap(), None);

        let nothing = [0; 4];
        let one = [1, 0, 0, 0];
        let own = |byte| [&one[..], &[byte], &one, &[0, 0]].concat();
        let said = |count: u8, each: &[Vec<u8>]| {
            [&nothing[..], &[count, 0, 0, 0], &each.concat()].concat()
        };
        assert!(Grants::decode(Some(&said(2, &[own(1), own(2)]))).is_ok());
        let of_nothing = [&one[..], &[1], &nothing].concat();
        for wrong in [
            said(2, &[own(2), own(1)]),
            said(2, &[own(1), own(1)]),
            said(1, &[of_nothing]),
        ] {
            let decoded = Grants::decode(Some(&wrong));
            assert_eq!(decoded, Err(DecodeError::Invalid), "{wrong:?}");
        }
        assert!(Grants::decode(Some(&said(0, &[own(1)]))).is_err(), "more");
    }
}
