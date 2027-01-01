//! Requests that end a sign-in with an app before its word ends.

use hyper::http::request::Parts;
use hyper::{Method, StatusCode, Uri};
use oleaph_client::Ending;
use oleaph_codec::Reader;
use oleaph_crypto::{Signature, Word};
use oleaph_edge::{Arriving, Asker};
use oleaph_storage::Bodies;
use oleaph_web::unescaped_text as text;

use crate::Apps;
use crate::answer::Answer;

/// The path's part, after the space, to which a request signs someone out: no app
/// is so named, as an app's name starts with a letter.
const LEAVE: &str = "_signout";

/// The space that a request of `method` to `uri` signs someone out of, if it asks
/// for that: to `/<space>/_signout`, or to `/_signout` at the origin of an app
/// of the space `hosted`, where its pages are.
pub(crate) fn left(method: &Method, uri: &Uri, hosted: Option<&str>) -> Option<String> {
    let mut path = uri.path().strip_prefix('/')?.split('/');
    let space = match hosted {
        Some(space) => space,
        None => path.next()?,
    };
    let is_it = path.next() == Some(LEAVE) && path.next().is_none();
    (is_it && method == Method::POST)
        .then(|| text(space))
        .flatten()
}

/// The word that `body` ends, and who says so: the word's key where its
/// signature follows the word, and else its app.
fn ending(body: &[u8]) -> Option<(Word, Ending)> {
    let mut reader = Reader::new(body);
    let word = Word::decode(&mut reader).ok()?;
    if reader.remaining() == 0 {
        return Some((word, Ending::App));
    }
    let signature = Signature::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some((word, Ending::Key(Box::new(signature))))
}

/// The answer to the request of `parts` with the body `arriving`, which signs
/// someone out of the space called `name`.
pub(crate) async fn answer(
    apps: &impl Apps,
    name: &str,
    (parts, arriving): (&Parts, Arriving),
) -> Answer {
    let (body, _load) = match arriving.whole(Bodies::DEFAULT.request()).await {
        Ok(whole) => whole,
        Err(unread) => return Answer::unread(unread),
    };
    let Some((word, ending)) = ending(&body) else {
        return Answer::why(
            StatusCode::BAD_REQUEST,
            "the body is the word, then the signature of its farewell or nothing".to_owned(),
        );
    };
    if let Ending::Key(signature) = &ending
        && !word.is_ended_by(signature)
    {
        Asker::of(&parts.extensions).failed();
        return Answer::why(
            StatusCode::UNAUTHORIZED,
            "another key signed that the word ends".to_owned(),
        );
    }
    let Some(space) = apps.space(name).await else {
        return Answer::unnamed(name);
    };
    if apps.ends(space, &word, &ending).await {
        Answer::left()
    } else {
        Answer::why(
            StatusCode::CONFLICT,
            "the space may still take the word".to_owned(),
        )
    }
}
