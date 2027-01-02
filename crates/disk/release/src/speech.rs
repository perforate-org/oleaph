//! How a program of Oleaph talks to a node, by names that the two compare as
//! they connect: each says all that it speaks, and they go by the best that
//! both do.

use crate::TOGETHER;

/// What the clients of this release speak.
const CLIENTS: &str = clients(
    env!("CARGO_PKG_VERSION_PRE"),
    concat!("oleaph-client/", env!("CARGO_PKG_VERSION")),
);

/// What the clients of a release speak, whose number a change of what they say
/// or are told raises: seldom, as they are built into programs that stay as they
/// are for long. Those of a `trial` speak what is its `own`, as it goes together
/// with no other release.
const fn clients<'name>(trial: &str, own: &'name str) -> &'name str {
    if trial.is_empty() {
        "oleaph-client/1"
    } else {
        own
    }
}

/// Who talks to a node, which decides what is said and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Speech {
    /// Nodes among each other, and the operator's own commands. What they say
    /// may change with each pair of numbers ([`TOGETHER`]), so a release
    /// speaks as the one before it did too: nodes change one after the other.
    Nodes,
    /// Clients, which stay as they are though the nodes change.
    Clients,
}

impl Speech {
    /// Every one.
    pub const ALL: [Self; 2] = [Self::Nodes, Self::Clients];

    /// The names of all that this release speaks so, the best first. One that
    /// another release speaks is added with what reads and writes it.
    #[must_use]
    pub const fn names(self) -> &'static [&'static str] {
        match self {
            Self::Nodes => &[TOGETHER],
            Self::Clients => &[CLIENTS],
        }
    }

    /// The best that this release speaks so.
    #[must_use]
    pub const fn best(self) -> &'static str {
        match self {
            Self::Nodes => TOGETHER,
            Self::Clients => CLIENTS,
        }
    }

    /// The one of its [names](Self::names) that `name` is, if this release
    /// speaks it.
    #[must_use]
    pub fn known(self, name: &[u8]) -> Option<&'static str> {
        let mut names = self.names().iter().copied();
        names.find(|known| known.as_bytes() == name)
    }

    /// Whose `name` is, if this release speaks it.
    #[must_use]
    pub fn of(name: &[u8]) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|speech| speech.known(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::{CLIENTS, Speech, clients};
    use crate::{RELEASE, TOGETHER};

    #[test]
    fn a_name_tells_who_talks() {
        for speech in Speech::ALL {
            assert_eq!(speech.names().first(), Some(&speech.best()));
            for name in speech.names() {
                assert_eq!(Speech::of(name.as_bytes()), Some(speech));
                assert_eq!(speech.known(name.as_bytes()), Some(*name));
            }
            assert_eq!(speech.known(b"oleaph/9999.0/"), None);
        }
        assert_eq!(Speech::of(b"oleaph/9999.0/"), None);
        assert_eq!(Speech::Nodes.known(CLIENTS.as_bytes()), None);
    }

    /// The minor number of a release that is no trial, and comes after another
    /// of the same major one.
    fn follows(release: &str) -> Option<(u32, u32)> {
        let (major, rest) = release.split_once('.')?;
        let (minor, _patch) = rest.split_once('.')?;
        let (major, minor) = (major.parse().ok()?, minor.parse().ok()?);
        // Nodes go from one release to the next from 0.1 on.
        ((major, minor) > (0, 1) && !release.contains('-')).then_some((major, minor))
    }

    #[test]
    fn nodes_speak_as_the_release_before_did() {
        let names = Speech::Nodes.names();
        assert_eq!(follows("0.1.3"), None);
        assert_eq!(follows("0.2.0-alpha.1"), None);
        assert_eq!(follows("0.2.1"), Some((0, 2)));
        match follows(RELEASE) {
            None => assert_eq!(names, [TOGETHER]),
            Some((major, 0)) => {
                let last = format!("oleaph/{}.", major - 1);
                assert!(names.iter().any(|name| name.starts_with(&last)));
            }
            Some((major, minor)) => {
                let last = format!("oleaph/{major}.{}/", minor - 1);
                assert!(names.contains(&&*last), "{names:?}");
            }
        }
    }

    //= docs/install.md#which-versions-go-together
    //# A trial version, such as `0.1.0-alpha.1`, talks only to the very same one.
    #[test]
    fn the_clients_of_a_trial_speak_as_no_others_do() {
        let own = "oleaph-client/0.1.0-alpha.1";
        assert_eq!(clients("alpha.1", own), own);
        let released = clients("", own);
        assert_eq!(released, clients("", "oleaph-client/0.2.0"));
        assert_ne!(released, own);
    }
}
