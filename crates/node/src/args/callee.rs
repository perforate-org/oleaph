//! An app that a daemon's program calls.

use std::fmt;
use std::str::FromStr;

use oleaph_meta::SpaceName;
use oleaph_storage::AppName;

/// An app that a daemon's program calls: one of the daemon's space, or, as
/// `<app>.<space>`, one of another space.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Callee {
    space: Option<SpaceName>,
    app: AppName,
}

/// Text that names no [`Callee`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("an app is named <app>, or <app>.<space> in another space")]
pub struct BadCallee;

impl Callee {
    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The space it is of, if that is not the daemon's.
    #[must_use]
    pub const fn space(&self) -> Option<&SpaceName> {
        self.space.as_ref()
    }

    /// The host at which the program finds it.
    #[must_use]
    pub fn host(&self) -> String {
        oleaph_http::inside_host(&self.app, self.space.as_ref().map(SpaceName::as_str))
    }
}

impl FromStr for Callee {
    type Err = BadCallee;

    fn from_str(text: &str) -> Result<Self, BadCallee> {
        let (app, space) = match text.split_once('.') {
            Some((app, space)) => (app, Some(space.parse().map_err(|_| BadCallee)?)),
            None => (text, None),
        };
        let app = app.parse().map_err(|_| BadCallee)?;
        Ok(Self { space, app })
    }
}

impl fmt::Display for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.space {
            Some(space) => write!(f, "{}.{space}", self.app),
            None => self.app.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BadCallee, Callee};

    //= docs/daemons.md#calling-an-app
    //# The address is `http://`, the app's name, then `.oleaph.internal`.
    #[test]
    fn an_app_is_at_a_host_of_its_own() {
        for (text, host) in [
            ("shop", "shop.oleaph.internal"),
            ("shop.market", "shop.market.oleaph.internal"),
        ] {
            let callee: Callee = text.parse().unwrap();
            assert_eq!(callee.to_string(), text);
            assert_eq!(callee.host(), host);
        }
        for bad in ["", "Shop", "shop.", ".market", "shop.market.other"] {
            assert_eq!(bad.parse::<Callee>(), Err(BadCallee), "{bad:?}");
        }
    }
}
