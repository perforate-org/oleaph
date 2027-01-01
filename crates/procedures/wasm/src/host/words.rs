//! The host side of the `words` interface: what an app that signs people in
//! says of whom a session key speaks for, which lies among its keys.

use oleaph_codec::Reader;
use oleaph_crypto::{Delegation, Said, VerifyingKey};
use oleaph_storage::{Call, Calling, Deadline, Ends, Given, SignIns, Unread, Whereabouts, group};

use super::serve::{self, Naming};
use crate::host::oleaph::db::words::{Fault, Host as Words, Word};
use crate::host::{Host, Refusal};

impl Words for Host {
    async fn give(&mut self, word: Word) -> Result<Vec<u8>, Fault> {
        let (said, ends) = told(word, self.now)?;
        let name = said.name();
        self.mailbox
            .ask(move |session, call| give(session, call, &name, ends))
            .await?;
        Ok(name.to_vec())
    }

    async fn withdraw(&mut self, name: Vec<u8>) -> Result<bool, Fault> {
        let name = name.try_into().map_err(|_| Fault::Malformed)?;
        self.mailbox
            .ask(move |session, call| withdraw(session, call, &name))
            .await
    }
}

/// What `word` says at `now`, and when its leaf may go.
fn told(word: Word, now: Deadline) -> Result<(Said, Ends), Fault> {
    let place = (word.audience.parse::<Whereabouts>()).map_err(|_| Fault::Malformed)?;
    let person = word.person.try_into().map_err(|_| Fault::Malformed)?;
    let mut reader = Reader::new(&word.key);
    let key = VerifyingKey::decode(&mut reader).map_err(|_| Fault::Malformed)?;
    reader.finish().map_err(|_| Fault::Malformed)?;
    let until = Deadline::from_millis(word.until);
    if until <= now || until > now.after(SignIns::LONGEST) {
        return Err(Fault::Untimely);
    }
    let audience = place.bytes().map_err(|_| Fault::Malformed)?;
    let said = Said::new(audience, person, Delegation::new(key, until.nanos()));
    Ok((said, Ends::After(until.since(now))))
}

/// Writes that the app says what it names `name`, unless it took that back.
fn give(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8; 32],
    ends: Ends,
) -> Result<Result<(), Fault>, Unread> {
    let leaf = group::word(name);
    let held = match serve::get(session, call, Naming::Own, &leaf)? {
        Ok(held) => held,
        Err(refusal) => return Ok(Err(refusal.into())),
    };
    if held.as_deref().and_then(Given::read) == Some(Given::Withdrawn) {
        return Ok(Err(Fault::Withdrawn));
    }
    let value = Given::Stands.leaf().to_vec();
    let put = serve::put(session, call, Naming::Own, &leaf, (value, ends))?;
    Ok(put.map(drop).map_err(Fault::from))
}

/// Writes that the app takes back what it names `name`, until that would have
/// ended: whether it stood.
fn withdraw(
    session: &mut Calling<'_, '_>,
    call: &Call,
    name: &[u8; 32],
) -> Result<Result<bool, Fault>, Unread> {
    let leaf = group::word(name);
    let held = match serve::get(session, call, Naming::Own, &leaf)? {
        Ok(held) => held,
        Err(refusal) => return Ok(Err(refusal.into())),
    };
    if held.as_deref().and_then(Given::read) != Some(Given::Stands) {
        return Ok(Ok(false));
    }
    let value = Given::Withdrawn.leaf().to_vec();
    let put = serve::replace(session, call, &leaf, value)?;
    Ok(put.map(|_stood| true).map_err(Fault::from))
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::ReadOnly => Self::ReadOnly,
            // A word is no number.
            Refusal::Undeclared | Refusal::NotAnInteger | Refusal::Overflow => Self::Undeclared,
        }
    }
}
