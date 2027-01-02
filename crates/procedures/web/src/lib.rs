//! What a request over HTTP asks of an app, and whether its caller asked it.
//!
//! A node that takes a request in turns it into a [`Call`]
//! ([`Mounted::visit`], [`asked`]); a replica that does not take the node's
//! word for who called turns the request its caller signed into the same
//! call ([`proven`]), and takes no other ([`vouched`]). Both have to read a
//! request alike, so how is told here, apart from any server.

use oleaph_crypto::Trust;
use oleaph_storage::{
    Access, AppName, Call, Caller, Clock, Deadline, Error, Face, Forged, Header, Incoming, Person,
    Shown, SignedRequest,
};

/// The header that tells an app's handler where the node mounts it.
///
/// Its value is `/<space>/<app>`, as a reverse proxy tells an app
/// below a path: what the handler sees of a request's path lies under it,
/// and a page the handler serves links there. The node sets it, in place
/// of any the client sent.
pub const MOUNTED: &str = "x-forwarded-prefix";

/// Why a request asks for no call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unasked {
    /// Its path is not `/<space>/<app>/<procedure>` of a well-named
    /// app.
    #[error("the path names no app's procedure")]
    Unnamed,
    /// Its query holds a field that its path does not take, or one that
    /// does not decode; or its body does not.
    #[error("the query or the body does not decode")]
    Malformed,
    /// Its method is neither a query's nor an update's.
    #[error("the method is neither a query's nor an update's")]
    Method,
}

/// Where an app is mounted, and what a request asks for below it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mounted {
    /// Where the app is mounted, `/<space>/<app>` as the path spells
    /// it: the handler is told in [`MOUNTED`].
    mount: String,
    /// What the handler is asked for: `/<rest>`, and the query.
    target: String,
}

impl Mounted {
    /// The space and the app that the path of `target`, a path and its
    /// query, names, and what is asked for below them, if it names both.
    #[must_use]
    pub fn below(target: &str) -> Option<(String, AppName, Self)> {
        let (path, query) = parted(target);
        let mut path = path.splitn(4, '/');
        let (Some(""), Some(space), Some(app)) = (path.next(), path.next(), path.next()) else {
            return None;
        };
        let mount = format!("/{space}/{app}");
        let space = unescaped_text(space)?;
        let app = unescaped_text(app)?.parse().ok()?;
        let rest = path.next().unwrap_or_default();
        let asked = query.map_or_else(|| format!("/{rest}"), |query| format!("/{rest}?{query}"));
        Some((
            space,
            app,
            Self {
                mount,
                target: asked,
            },
        ))
    }

    /// What a request for `target` at an app's own origin asks for: the app
    /// is mounted at `/`, and asked for the whole path.
    #[must_use]
    pub fn hosted(target: &str) -> Self {
        Self {
            mount: "/".to_owned(),
            target: target.to_owned(),
        }
    }

    /// The path and query below where the app is mounted, from its `/`.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The call of the handler of `shown`, which is mounted here, with the
    /// request of `method`, with `headers` and `body`, and [`MOUNTED`] in
    /// place of any it has.
    ///
    /// # Errors
    ///
    /// [`Unasked::Method`] for a method an app's handler is not asked
    /// with; [`Unasked::Malformed`] when the request is too large to call
    /// with.
    pub fn visit(
        self,
        shown: Shown,
        method: &str,
        headers: impl IntoIterator<Item = Header>,
        body: Vec<u8>,
    ) -> Result<Call, Unasked> {
        let method = method.parse().map_err(|_| Unasked::Method)?;
        let headers = headers
            .into_iter()
            .filter(|(name, _)| &**name != MOUNTED)
            .chain([(MOUNTED.into(), self.mount.into_bytes())])
            .collect();
        let incoming = Incoming::new(method, &self.target, headers, body);
        Call::web(shown, &incoming).map_err(|_| Unasked::Malformed)
    }
}

/// The name of the space, and the call of an app's procedure on it,
/// that a request of `method` for `target`, a path and its query, with
/// `body` asks for.
///
/// # Errors
///
/// As [`Unasked`] says.
pub fn asked(method: &str, target: &str, body: Vec<u8>) -> Result<(String, Call), Unasked> {
    let access = match method {
        "GET" => Access::Read,
        "POST" | "PUT" | "PATCH" | "DELETE" => Access::Write,
        _ => return Err(Unasked::Method),
    };
    let (path, query) = parted(target);
    let mut path = path.split('/');
    let (Some(""), Some(space), Some(app), Some(procedure), None) = (
        path.next(),
        path.next(),
        path.next(),
        path.next(),
        path.next(),
    ) else {
        return Err(Unasked::Unnamed);
    };
    let space = unescaped_text(space).ok_or(Unasked::Unnamed)?;
    let app: AppName = unescaped_text(app)
        .and_then(|app| app.parse().ok())
        .ok_or(Unasked::Unnamed)?;
    let procedure = unescaped(procedure).ok_or(Unasked::Unnamed)?;
    let Fields {
        prefixes,
        shared,
        mut args,
    } = Fields::of(query.unwrap_or_default())?;
    if !body.is_empty() {
        args.push(body);
    }
    let call = Call::app(app, procedure, prefixes, args)
        .with_shared(shared)
        .with_access(access);
    Ok((space, call))
}

/// The prefixes a query declares, within the app's area and outside it,
/// and the arguments it gives.
struct Fields {
    prefixes: Vec<Vec<u8>>,
    shared: Vec<Vec<u8>>,
    args: Vec<Vec<u8>>,
}

impl Fields {
    /// The prefixes and the arguments `query` gives, each in its order.
    fn of(query: &str) -> Result<Self, Unasked> {
        let mut prefixes = Vec::new();
        let mut shared = Vec::new();
        let mut args = Vec::new();
        for field in query.split('&').filter(|field| !field.is_empty()) {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let value = unescaped(value).ok_or(Unasked::Malformed)?;
            match name {
                "key" => prefixes.push(value),
                "shared" => shared.push(value),
                "arg" => args.push(value),
                _ => return Err(Unasked::Malformed),
            }
        }
        Ok(Self {
            prefixes,
            shared,
            args,
        })
    }
}

/// Why a call that carries a signed request is not its signer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unproven {
    /// It carries none, or is no app's.
    #[error("the call carries no request its caller signed")]
    Unsigned,
    /// The request does not speak for its caller.
    #[error("{0}")]
    Forged(Forged),
    /// The request asks for another call.
    #[error("its caller signed a request for another call")]
    Another,
}

/// `call` as the caller of `request`, which has `body`, makes it: by them,
/// and, when it may write, delivered once, until the request expires.
///
/// # Errors
///
/// When a part of the request is too long to encode.
pub fn called_by(request: &SignedRequest, body: &[u8], call: Call) -> Result<Call, Error> {
    let (sender, delivery) = request.identity(body)?;
    let call = call.by(Caller::Principal(sender));
    Ok(match call.access() {
        // Every member that makes the call of the request finds its number.
        Access::Read => call.numbered(delivery.id().into()),
        Access::Write | _ => call.delivering(delivery),
    })
}

/// The cookie, and the header, that tell whoever makes a request from others.
///
/// The header is for a client that keeps no cookies, and goes first. Both may
/// hold anything, and prove nothing: they only choose among the versions of an
/// app that people get.
pub const PERSON: &str = "oleaph-person";

/// The call that `request` with `body` asks for of `shown`, which meets the
/// web as `face`, on the space called `space`.
///
/// It is as [`called_by`] the request's caller, and carries the request as
/// its proof. An app's handler is told only of the headers the signature
/// covers, and of the host. The call is of whom [`PERSON`] names, if it covers
/// that header, or else of the caller.
///
/// # Errors
///
/// [`Unasked::Unnamed`] when the request is to another app, and as
/// [`Unasked`] says.
pub fn proven(
    request: SignedRequest,
    body: &[u8],
    (space, shown): (&str, &Shown),
    face: Face,
) -> Result<Call, Unasked> {
    let (method, host, target, headers) = request.parts();
    let mounted = mounted(&request, (space, shown)).ok_or(Unasked::Unnamed)?;
    let said = headers.iter().find(|(name, _)| **name == *PERSON);
    let person = said.and_then(|(_, name)| Person::told(name));
    let call = if face == Face::Handler {
        let host = ("host".into(), host.as_bytes().to_vec());
        let told = headers.iter().cloned().chain([host]);
        mounted.visit(shown.clone(), method, told, body.to_vec())?
    } else {
        let (to, call) = asked(method, target, body.to_vec())?;
        if to != space || call.shown().as_ref() != Some(shown) {
            return Err(Unasked::Unnamed);
        }
        call
    };
    let call = called_by(&request, body, call.of_person(person));
    let call = call.map_err(|_| Unasked::Malformed)?;
    Ok(call.proven(request))
}

/// Checks that the caller of `call` signed the request it carries, at `now`
/// by a shard's clock and with `trust`.
///
/// The request has to ask for this very call of the space called
/// `space`, whose app meets the web as `face`. It is what [`stands`] and
/// [`asks`] check together.
///
/// # Errors
///
/// As [`Unproven`] says.
pub fn vouched(
    call: &Call,
    (space, face): (&str, Face),
    (now, trust): (Deadline, &Trust),
) -> Result<(), Unproven> {
    stands(call, now, trust)?;
    asks(call, space, face)
}

/// Checks what of [`vouched`] depends on when it is: that the request `call`
/// carries may be taken at `now`, and that its keys speak then.
///
/// # Errors
///
/// As [`Unproven`] says.
pub fn stands(call: &Call, now: Deadline, trust: &Trust) -> Result<(), Unproven> {
    let request = call.proof().ok_or(Unproven::Unsigned)?;
    let stands = request.stands(Clock::Shard(now), trust);
    stands.map_err(Unproven::Forged)
}

/// Checks the rest of what [`vouched`] does, which is the same whenever it
/// is asked, and takes long: that the last key of the request `call` carries
/// signed it, and that it asks for this very call.
///
/// # Errors
///
/// As [`Unproven`] says.
pub fn asks(call: &Call, space: &str, face: Face) -> Result<(), Unproven> {
    let (Some(request), Some(shown)) = (call.proof(), call.shown()) else {
        return Err(Unproven::Unsigned);
    };
    let body = body_of(request, call, face).ok_or(Unproven::Another)?;
    if !request.is_signed(&body) {
        return Err(Unproven::Forged(Forged::Signature));
    }
    let asked = proven(request.clone(), &body, (space, &shown), face).map(|asked| {
        // Where the space lies is not for its caller to know: whoever checks
        // this knows which space is there.
        match call.place() {
            Some(area) => asked.within(area.clone()),
            None => asked,
        }
    });
    // Nor whether a shard gives it random values.
    if asked.as_ref() == Ok(&call.clone().drawing(None)) {
        Ok(())
    } else {
        Err(Unproven::Another)
    }
}

/// The body of `request`, as `call` holds it if the request asks for it:
/// `None` when it does not.
fn body_of(request: &SignedRequest, call: &Call, face: Face) -> Option<Vec<u8>> {
    match face {
        Face::Handler => call.incoming().map(|incoming| incoming.into_parts().3),
        Face::Procedures if call.is_web() => None,
        Face::Procedures | _ => {
            let (method, _, target, _) = request.parts();
            let (_, bare) = asked(method, target, Vec::new()).ok()?;
            let body = call.args().get(bare.args().len());
            Some(body.cloned().unwrap_or_default())
        }
    }
}

/// Where `request` finds `shown` of the space called `space`: at its
/// origin, when its host names one as `<shown>.<space>.<base>`, or else
/// below its path, where only the version of an app that runs is. `None`
/// when it is to another.
fn mounted(request: &SignedRequest, (space, shown): (&str, &Shown)) -> Option<Mounted> {
    let (_, host, target, _) = request.parts();
    let mut labels = host.splitn(3, '.');
    let hosted = match (labels.next(), labels.next(), labels.next()) {
        (Some(first), Some(second), Some(_base)) if second == space => first.parse::<Shown>().ok(),
        _ => None,
    };
    let (named, to, mounted) = if let Some(hosted) = hosted {
        (space.to_owned(), hosted, Mounted::hosted(target))
    } else {
        let (named, app, mounted) = Mounted::below(target)?;
        (named, app.into(), mounted)
    };
    (named == space && to == *shown).then_some(mounted)
}

/// The path and the query of `target`.
fn parted(target: &str) -> (&str, Option<&str>) {
    target
        .split_once('?')
        .map_or((target, None), |(path, query)| (path, Some(query)))
}

/// What the cookies named `named` hold, of those that the `Cookie` headers
/// `sent` carry, in their order. A header that is no text carries none.
pub fn cookies<'sent>(
    sent: impl IntoIterator<Item = &'sent [u8]>,
    named: &str,
) -> impl Iterator<Item = &'sent str> {
    sent.into_iter()
        .filter_map(|header| str::from_utf8(header).ok())
        .flat_map(|header| header.split(';'))
        .filter_map(move |cookie| {
            let (name, value) = cookie.trim().split_once('=')?;
            (name == named).then_some(value)
        })
}

/// `escaped` percent-decoded, as UTF-8.
#[must_use]
pub fn unescaped_text(escaped: &str) -> Option<String> {
    String::from_utf8(unescaped(escaped)?).ok()
}

/// `escaped` with each `%` and the two hex digits after it made the byte
/// they spell: `None` when a `%` is not followed by two.
fn unescaped(escaped: &str) -> Option<Vec<u8>> {
    let mut bytes = escaped.bytes();
    let mut out = Vec::with_capacity(escaped.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            let digits = std::str::from_utf8(&digits).ok()?;
            if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(digits, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
