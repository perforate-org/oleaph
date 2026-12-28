//! Where a database is and how to enter it.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// The port `PostgreSQL` listens at unless told.
const PORT: u16 = 5432;

/// Where a database is and who enters it, as `PostgreSQL`'s own tools write it:
/// `postgres://user:password@host:port/database?sslmode=verify-full&sslrootcert=ca.pem`.
///
/// What is left out is the port 5432, and the database called as the user.
/// Without `sslmode`, a host that is not the machine itself is spoken with
/// over TLS. There, its certificate always has to be good for its name, also
/// where the `sslmode` would settle for less: it is to be one that the roots
/// Mozilla trusts vouch for, or those in the file `sslrootcert`.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    user: String,
    password: Option<String>,
    host: String,
    port: u16,
    database: String,
    privacy: Privacy,
}

/// Whether others may read what is said to a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Privacy {
    /// It is sent as it is.
    Plain,
    /// It goes over TLS, to whom the roots vouch for: Mozilla's, and those
    /// in a file.
    Tls(Option<PathBuf>),
}

/// Why a text is no [`Address`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadAddress {
    /// It is laid out otherwise.
    #[error("an address of a database reads postgres://user:password@host:port/database")]
    Layout,
    /// It names nobody to enter as.
    #[error("the address names no user")]
    Nobody,
    /// It asks for what is not known here.
    #[error("the address has the parameter {0}, of which only sslmode and sslrootcert are known")]
    Parameter(String),
    /// Its `sslmode` is none.
    #[error("sslmode is disable or verify-full, not {0}")]
    Mode(String),
}

impl Address {
    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    pub(crate) const fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn database(&self) -> &str {
        &self.database
    }

    pub(crate) const fn privacy(&self) -> &Privacy {
        &self.privacy
    }
}

impl FromStr for Address {
    type Err = BadAddress;

    fn from_str(text: &str) -> Result<Self, BadAddress> {
        let rest = ["postgres://", "postgresql://"]
            .iter()
            .find_map(|scheme| text.strip_prefix(scheme))
            .ok_or(BadAddress::Layout)?;
        let (rest, parameters) = rest.split_once('?').unwrap_or((rest, ""));
        let (place, database) = rest.split_once('/').unwrap_or((rest, ""));
        let (who, place) = place.rsplit_once('@').ok_or(BadAddress::Nobody)?;
        let (user, password) = match who.split_once(':') {
            Some((user, password)) => (user, Some(plain(password)?)),
            None => (who, None),
        };
        let user = plain(user)?;
        if user.is_empty() {
            return Err(BadAddress::Nobody);
        }
        let (host, port) = placed(place)?;
        let database = Some(plain(database)?).filter(|named| !named.is_empty());
        let (mut mode, mut root) = (None, None);
        for parameter in parameters.split('&').filter(|piece| !piece.is_empty()) {
            let (name, value) = parameter.split_once('=').ok_or(BadAddress::Layout)?;
            match name {
                "sslmode" => mode = Some(plain(value)?),
                "sslrootcert" => root = Some(PathBuf::from(plain(value)?)),
                _ => return Err(BadAddress::Parameter(name.to_owned())),
            }
        }
        let privacy = match mode.as_deref() {
            Some("disable") => Privacy::Plain,
            None if root.is_none() && is_here(&host) => Privacy::Plain,
            None | Some("require" | "verify-ca" | "verify-full") => Privacy::Tls(root),
            Some(other) => return Err(BadAddress::Mode(other.to_owned())),
        };
        Ok(Self {
            database: database.unwrap_or_else(|| user.clone()),
            user,
            password,
            host,
            port,
            privacy,
        })
    }
}

/// The host and the port of `place`. An IPv6 address is in brackets.
fn placed(place: &str) -> Result<(String, u16), BadAddress> {
    let (host, port) = match place.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest.split_once(']').ok_or(BadAddress::Layout)?;
            (
                host,
                after
                    .strip_prefix(':')
                    .or_else(|| after.is_empty().then_some("")),
            )
        }
        None => match place.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (place, Some("")),
        },
    };
    let port = match port.ok_or(BadAddress::Layout)? {
        "" => PORT,
        port => port.parse().map_err(|_| BadAddress::Layout)?,
    };
    let host = plain(host)?;
    if host.is_empty() {
        return Err(BadAddress::Layout);
    }
    Ok((host, port))
}

/// Whether `host` is the machine itself.
fn is_here(host: &str) -> bool {
    let address = host.parse::<std::net::IpAddr>();
    host == "localhost" || address.is_ok_and(|address| address.is_loopback())
}

/// `text` without its percent escapes.
fn plain(text: &str) -> Result<String, BadAddress> {
    let mut pieces = text.split('%');
    let mut bytes = pieces.next().unwrap_or_default().as_bytes().to_vec();
    for piece in pieces {
        let (digits, rest) = piece.split_at_checked(2).ok_or(BadAddress::Layout)?;
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return Err(BadAddress::Layout);
        }
        bytes.push(u8::from_str_radix(digits, 16).map_err(|_| BadAddress::Layout)?);
        bytes.extend_from_slice(rest.as_bytes());
    }
    String::from_utf8(bytes).map_err(|_| BadAddress::Layout)
}

/// Without the password.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            user,
            host,
            port,
            database,
            ..
        } = self;
        write!(f, "{user}@{host}:{port}/{database}")
    }
}

/// As it shows: whoever reads a log is not to learn the password.
impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::{Address, BadAddress, Privacy};

    fn read(text: &str) -> Address {
        text.parse().unwrap()
    }

    #[test]
    fn an_address_says_where_and_who() {
        let full = read("postgres://reader:s%40cret%2f@db.example:6000/my%20shop?sslmode=disable");
        assert_eq!(
            (full.user(), full.password(), full.host(), full.port()),
            ("reader", Some("s@cret/"), "db.example", 6000)
        );
        assert_eq!(full.database(), "my shop");
        assert_eq!(full.privacy(), &Privacy::Plain);
        let short = read("postgresql://reader@[::1]");
        assert_eq!(
            (
                short.password(),
                short.host(),
                short.port(),
                short.database()
            ),
            (None, "::1", 5432, "reader")
        );
        assert_eq!(read("postgres://a@[::1]:7/b").port(), 7);
    }

    //= docs/search-engine.md#from-postgresql
    //# Except on the machine itself, the connection uses TLS
    #[test]
    fn what_goes_to_another_machine_is_private_unless_told() {
        let privacy = |text: &str| read(text).privacy().clone();
        assert_eq!(privacy("postgres://a@localhost"), Privacy::Plain);
        assert_eq!(privacy("postgres://a@127.0.0.1"), Privacy::Plain);
        assert_eq!(privacy("postgres://a@10.0.0.1"), Privacy::Tls(None));
        for mode in ["require", "verify-ca", "verify-full"] {
            let text = format!("postgres://a@localhost?sslmode={mode}&sslrootcert=/ca.pem");
            assert_eq!(privacy(&text), Privacy::Tls(Some("/ca.pem".into())));
        }
        let rooted = privacy("postgres://a@localhost?sslrootcert=ca.pem");
        assert_eq!(rooted, Privacy::Tls(Some("ca.pem".into())));
    }

    #[test]
    fn what_is_no_address_is_told_so() {
        let refused = |text: &str| text.parse::<Address>().unwrap_err();
        for text in [
            "mysql://a@b",
            "postgres://a@",
            "postgres://a@b:port",
            "postgres://a@[::1",
            "postgres://a@[::1]7",
            "postgres://a%4@b",
            "postgres://a%+4@b",
            "postgres://a%ff@b",
            "postgres://a@b?sslmode",
        ] {
            assert_eq!(refused(text), BadAddress::Layout, "{text}");
        }
        assert_eq!(refused("postgres://b/c"), BadAddress::Nobody);
        assert_eq!(refused("postgres://:x@b"), BadAddress::Nobody);
        assert_eq!(
            refused("postgres://a@b?options=x"),
            BadAddress::Parameter("options".to_owned())
        );
        assert_eq!(
            refused("postgres://a@b?sslmode=prefer"),
            BadAddress::Mode("prefer".to_owned())
        );
    }

    //= docs/search-engine.md#from-postgresql
    //# It never shows a password.
    #[test]
    fn the_password_is_not_shown() {
        let address = read("postgres://a:secret@b/c");
        assert_eq!(address.to_string(), "a@b:5432/c");
        assert_eq!(format!("{address:?}"), "Address(a@b:5432/c)");
    }
}
