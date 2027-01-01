//! What a client says it follows, and the question that is.

use std::collections::BTreeMap;
use std::sync::Arc;

use hyper::header::{
    ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, AUTHORIZATION, CONNECTION, CONTENT_LENGTH,
    CONTENT_TYPE, COOKIE, HeaderMap, HeaderName, HeaderValue, SEC_WEBSOCKET_EXTENSIONS,
    SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::{Method, Uri};
use oleaph_crypto::{Principal, Trust};
use oleaph_edge::Asker;
use oleaph_query::json::Request;
use oleaph_shard::SpaceId;
use oleaph_storage::{Call, Deadline, Face};
use oleaph_web::{PERSON, Unasked};
use serde::Deserialize;

use crate::answer::Answer;
use crate::asked::rates::{Rates, Tab};
use crate::asked::{Asked, Visit, person, space_of};
use crate::fetched::Fetch;
use crate::pages::origin;
use crate::signed::{self, Claim, Signing, Witness};
use crate::{Apps, Door};

/// The headers that what is followed may have besides those of the request
/// that opened the connection, and those of its signature. A proxy in front
/// of the server saw no other, and may have had something to say of it.
const TAKEN: [HeaderName; 5] = [
    ACCEPT,
    ACCEPT_LANGUAGE,
    AUTHORIZATION,
    CONTENT_TYPE,
    // Which a client gives what it signs that is no `GET`.
    HeaderName::from_static("idempotency-key"),
];

/// The most bytes a name has.
const LONGEST: usize = 256;

/// The key derivation context of an [`Ask`]'s name.
const NAMING: &str = "oleaph 2026-12 live question";

/// What a client says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(super) enum Said {
    Follow(Followed),
    Leave(Left),
}

/// That it follows a request from now on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Followed {
    #[serde(rename = "follow")]
    name: String,
    path: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: String,
}

/// That it follows one no longer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Left {
    #[serde(rename = "leave")]
    name: String,
}

impl Left {
    pub(super) fn into_name(self) -> String {
        self.name
    }
}

impl Said {
    /// What `text` says, if it is a message.
    pub(super) fn read(text: &str) -> Option<Self> {
        let said: Self = serde_json::from_str(text).ok()?;
        let (Self::Follow(Followed { name, .. }) | Self::Leave(Left { name })) = &said;
        (name.len() <= LONGEST).then_some(said)
    }

    /// The messages that the lines of `body` are, if each is one.
    pub(super) fn of_lines(body: &[u8]) -> Option<Vec<Self>> {
        let body = std::str::from_utf8(body).ok()?;
        let lines = body.lines().filter(|line| !line.trim().is_empty());
        lines
            .map(Self::read)
            .collect::<Option<Vec<_>>>()
            .filter(|said| !said.is_empty())
    }

    /// To follow each `path` of `query`, as itself, if it has nothing else.
    pub(super) fn of_query(query: &str) -> Option<Vec<Self>> {
        let said = crate::asked::form(query).map(|(name, value)| {
            let path = value.ok().filter(|_| name == "path")?;
            Some(Self::Follow(Followed {
                name: path.clone(),
                path,
                method: None,
                headers: BTreeMap::new(),
                body: String::new(),
            }))
        });
        said.collect::<Option<Vec<_>>>()
            .filter(|said| !said.is_empty())
    }
}

/// Takes from `headers` what is of the connection that they open, not of what
/// is asked over it.
pub(super) fn bare(headers: &mut HeaderMap) {
    for upgrading in [
        // An answer is sent as text.
        ACCEPT_ENCODING,
        CONNECTION,
        CONTENT_LENGTH,
        CONTENT_TYPE,
        SEC_WEBSOCKET_EXTENSIONS,
        SEC_WEBSOCKET_KEY,
        SEC_WEBSOCKET_PROTOCOL,
        SEC_WEBSOCKET_VERSION,
        UPGRADE,
    ] {
        let _gone = headers.remove(upgrading);
    }
    // Which this server's channels tell of, and no client.
    let _gone = headers.remove(super::super::ID);
}

/// Takes from `headers` who asks.
pub(super) fn unknown(headers: &mut HeaderMap) {
    for name in [COOKIE, AUTHORIZATION, HeaderName::from_static(PERSON)] {
        let _gone = headers.remove(name);
    }
}

/// A question, whose answer is kept up to date. Two are equal if they are
/// asked with the same, whoever pays.
#[derive(Debug, Clone)]
pub(super) struct Ask {
    name: [u8; 32],
    what: Arc<What>,
    tab: Tab,
    whom: Asker,
}

/// What is asked.
#[derive(Debug)]
pub(super) enum What {
    /// A call that only reads, of an app's handler or of a procedure.
    Call(SpaceId, Call, Face),
    /// A query of a space's graph, by whoever signed it.
    Query(SpaceId, Option<Principal>, Request),
}

impl PartialEq for Ask {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Ask {}

impl std::hash::Hash for Ask {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl Ask {
    pub(super) fn what(&self) -> &What {
        &self.what
    }

    /// Who pays for what the answer burns.
    pub(super) const fn tab(&self) -> &Tab {
        &self.tab
    }

    /// Who first asked it, who the node holds the answer for.
    pub(super) const fn whom(&self) -> Asker {
        self.whom
    }
}

/// A question that a client follows.
#[derive(Debug)]
pub(super) struct Question {
    /// As the client asks it.
    own: Ask,
    /// As nobody in particular does, whose answer is everybody's if the app
    /// says so of the client's own.
    shared: Option<Ask>,
    /// Who signed it, if anyone.
    signing: Option<Signing>,
}

impl Question {
    pub(super) const fn own(&self) -> &Ask {
        &self.own
    }

    pub(super) const fn shared(&self) -> Option<&Ask> {
        self.shared.as_ref()
    }

    /// Whether whoever signed it, if anyone, is still spoken for, as `trust`
    /// checks at `now`.
    pub(super) fn stands(&self, checking: (Deadline, &Trust)) -> bool {
        let signing = self.signing.as_ref();
        signing.is_none_or(|signing| signing.stands(checking))
    }

    /// Whether the app whose word says who signed it, if one does, still says so,
    /// as `apps` hear.
    pub(super) async fn is_heard(&self, apps: &impl Apps) -> bool {
        match &self.signing {
            Some(signing) => signing.is_heard(apps).await,
            None => true,
        }
    }
}

/// The name of a question: a BLAKE3 hash of all it is asked with.
struct Naming(blake3::Hasher);

impl Naming {
    fn new() -> Self {
        Self(blake3::Hasher::new_derive_key(NAMING))
    }

    fn put(mut self, part: &[u8]) -> Self {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        let _self = self.0.update(&length.to_le_bytes()).update(part);
        self
    }

    fn headers(self, headers: &HeaderMap) -> Self {
        let mut headers: Vec<_> = headers.iter().collect();
        // Those of one name stay in their order.
        headers.sort_by_key(|(name, _)| name.as_str());
        headers.into_iter().fold(self, |naming, (name, value)| {
            naming.put(name.as_str().as_bytes()).put(value.as_bytes())
        })
    }

    fn signer(self, signer: Option<&Principal>) -> Self {
        match signer {
            Some(signer) => self.put(signer.to_string().as_bytes()),
            None => self.put(b""),
        }
    }

    /// Whoever `signing` says, if anyone. Another signature of the same makes
    /// no other question, but where `witness` says that only the caller is
    /// believed: what was asked with the last one is refused once that expired.
    fn signed(self, (signing, witness): (Option<&Signing>, Witness)) -> Result<Self, Answer> {
        let naming = self.signer(signing.map(Signing::sender));
        let (Some(signing), Witness::Caller) = (signing, witness) else {
            return Ok(naming);
        };
        let (_, delivery) = signing.identity().map_err(Answer::unasked)?;
        Ok(naming.put(format!("{delivery:?}").as_bytes()))
    }

    fn done(self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }
}

/// The request that a client follows.
struct Followable {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Followed {
    /// The name that the client gave it.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// How many bytes there are to hold of it.
    pub(super) fn len(&self) -> usize {
        let headers = self.headers.iter();
        let headers = headers.map(|(name, value)| name.len().saturating_add(value.len()));
        [&self.name, &self.path, &self.body]
            .into_iter()
            .map(String::len)
            .chain(headers)
            .fold(0, usize::saturating_add)
    }

    /// The request that it is, with `headers`, those of the one that opened
    /// the connection.
    fn request(self, mut headers: HeaderMap) -> Result<Followable, Answer> {
        let malformed = || Answer::unasked(Unasked::Malformed);
        let method = self.method.as_deref().unwrap_or("GET");
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| malformed())?;
        // It is one to the same host, whatever it says.
        let path = Some(self.path).filter(|path| path.starts_with('/'));
        let uri: Uri = path
            .and_then(|path| path.parse().ok())
            .ok_or_else(malformed)?;
        for (name, value) in self.headers {
            let name: HeaderName = name.parse().map_err(|_| malformed())?;
            let value = HeaderValue::from_str(&value).map_err(|_| malformed())?;
            if !TAKEN.contains(&name) && !signed::is_of_signature(&name) && name != *PERSON {
                return Err(Answer::unfollowed(&format!(
                    "a request that is followed has no header {name} of its own"
                )));
            }
            let _former = headers.insert(name, value);
        }
        Ok(Followable {
            method,
            uri,
            headers,
            body: self.body.into_bytes(),
        })
    }

    /// The question that it is, asked of `apps` by `whom` over a connection
    /// opened with `headers`, once `rates` counted it: or why it is none.
    pub(super) async fn question<A: Apps>(
        self,
        (apps, rates): (&A, &Arc<Rates>),
        (headers, whom): (HeaderMap, Asker),
    ) -> Result<Question, Answer> {
        let mut request = self.request(headers)?;
        let checking = || (Deadline::of(apps.now()), apps.trust());
        let forged = |why| {
            whom.failed();
            Answer::forged(why)
        };
        let asking = (&request.method, &request.uri);
        let claim = Claim::of(asking, &request.headers, checking()).map_err(forged)?;
        let signing = match claim {
            Some(claim) => {
                let proven = claim.proven(&request.body, checking()).map_err(forged)?;
                let to = space_of(apps, &request.uri, &request.headers);
                Some(proven.to(apps, to).await.map_err(forged)?)
            }
            None => None,
        };
        // Another signature of the same makes no other question.
        signed::unsign(&mut request.headers);
        let (own, shared) = request.asks((apps, rates), signing.as_ref(), whom).await?;
        Ok(Question {
            own,
            shared,
            signing,
        })
    }
}

impl Followable {
    /// The questions it is, by who signed it, as [`Question`] has them.
    async fn asks<A: Apps>(
        self,
        (apps, rates): (&A, &Arc<Rates>),
        signing: Option<&Signing>,
        whom: Asker,
    ) -> Result<(Ask, Option<Ask>), Answer> {
        let (method, uri, headers) = (&self.method, &self.uri, &self.headers);
        let hosted = apps
            .hosting()
            .and_then(|hosting| hosting.hosted(uri, headers));
        let fetch = match &hosted {
            Some((space, _)) => Fetch::hosted(space, method, uri, headers),
            None => Fetch::of(method, uri, headers),
        };
        if fetch.is_some() {
            return Err(Answer::unfollowed("an object is not followed"));
        }
        let visit = match hosted {
            Some((space, shown)) => Some(Visit::hosted(space, shown, uri)),
            None => Visit::of(uri),
        };
        let signer = signing.map(Signing::sender);
        let Some(visit) = visit else {
            return Ok((
                self.apart((apps, signing), Tab::of(whom.network()), whom)
                    .await?,
                None,
            ));
        };
        let Some((space, faced)) = visit.met(apps).await else {
            return Err(Answer::unnamed(visit.space()));
        };
        let come = visit.wish(space, method, whom.network());
        let refused = |refusal: crate::asked::rates::Refusal| refusal.into_answer();
        come.pause(faced.pauses(), Deadline::of(apps.now()))
            .and_then(|()| rates.come(come, faced.limits()))
            .map_err(refused)?;
        let before = faced.limits().clone();
        let (visit, faced, _greeting) = visit.come(apps, (space, faced), (headers, signer)).await;
        let known = visit.wish(space, method, whom.network());
        let limits = (&before, faced.limits());
        let tab = rates.known(known, limits, signer).map_err(refused)?;
        if faced.face() != Face::Handler {
            return Ok((self.apart((apps, signing), tab, whom).await?, None));
        }
        if ![
            Method::GET,
            Method::from_bytes(b"QUERY").unwrap_or_default(),
        ]
        .contains(method)
        {
            return Err(Answer::unfollowed(READS));
        }
        let witness = apps.witness(space);
        let visited = |sent: &HeaderMap, body: Vec<u8>, by: Option<&Signing>| {
            let naming = Naming::new().put(b"visit").put(&space.get().to_le_bytes());
            let name = naming
                .put(method.as_str().as_bytes())
                .put(oleaph_edge::target_of(uri).as_bytes())
                .headers(sent)
                .signed((by, witness))?
                .put(&body)
                .done();
            let call = match (by, witness) {
                (Some(by), Witness::Caller) => {
                    let by = (Some(by.clone()), witness);
                    visit.clone().signed((method, sent), body, by)
                }
                (by, _) => {
                    let call = visit.clone().call(method, sent, body);
                    call.map(|call| signed::by(call, by.map(Signing::sender)))
                }
            };
            let call = call.map_err(Answer::unasked)?;
            Ok(Ask {
                name,
                what: Arc::new(What::Call(space, call, Face::Handler)),
                tab: tab.clone(),
                whom,
            })
        };
        // What says who asks is the client's own to be asked with.
        let is_anyones =
            method == Method::GET && signer.is_none() && !headers.contains_key(AUTHORIZATION);
        let shared = is_anyones.then(|| visited(&origin(headers), Vec::new(), None));
        let own = visited(headers, self.body.clone(), signing)?;
        Ok((own, shared.transpose()?))
    }

    /// The question it is of an app of procedures or of a space's graph, by
    /// whoever `signing` says, which `tab` pays for and `whom` asked first.
    async fn apart<A: Apps>(
        self,
        (apps, signing): (&A, Option<&Signing>),
        tab: Tab,
        whom: Asker,
    ) -> Result<Ask, Answer> {
        let naming = Naming::new().put(oleaph_edge::target_of(&self.uri).as_bytes());
        let naming = naming.put(&self.body);
        let signer = signing.map(Signing::sender);
        let asked = Asked::new(&self.method, &self.uri, self.body).map_err(Answer::unasked)?;
        let named = |space: String| async move {
            let id = apps.space(&space).await;
            id.ok_or_else(|| Answer::unnamed(&space))
        };
        let (naming, what) = match asked {
            Asked::Call { space, call } if call.access() == oleaph_storage::Access::Read => {
                let id = named(space.clone()).await?;
                let person = person(&self.headers);
                let call = call.of_person(person);
                let witness = apps.witness(id);
                let naming = naming.signed((signing, witness))?;
                let call = match (signing, witness) {
                    (Some(signing), Witness::Caller) => {
                        let on = (space.as_str(), Face::Procedures);
                        let call = signing.clone().sign(call, on, witness);
                        call.map_err(Answer::unasked)?
                    }
                    _ => signed::by(call, signer),
                };
                let naming = naming.put(format!("{person:?}").as_bytes());
                (naming, What::Call(id, call, Face::Procedures))
            }
            Asked::Query { space, request } => {
                let id = named(space.clone()).await?;
                if !apps.is_open(id, Door::Queries) {
                    return Err(Answer::closed(&space, Door::Queries));
                }
                let naming = naming.signer(signer);
                (naming, What::Query(id, signer.copied(), request))
            }
            Asked::Call { .. } | Asked::Search { .. } | Asked::Ask { .. } => {
                return Err(Answer::unfollowed(READS));
            }
        };
        let (What::Call(space, ..) | What::Query(space, ..)) = &what;
        Ok(Ask {
            name: naming.put(&space.get().to_le_bytes()).done(),
            what: Arc::new(what),
            tab,
            whom,
        })
    }
}

/// What may be followed, in words.
const READS: &str =
    "what is followed only reads: a GET or QUERY of an app, or a query to _gql or _sql";
