//! Joining a cluster by letters, which a node passes on that is not trusted.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_client::{Client, Signer};
use oleaph_crypto::KeyPurpose;
use oleaph_join::secret::SecretText;
use oleaph_join::{Anchors, origin};
use oleaph_letters::{Carrier, Mail};

use crate::cluster::key::unfit;
use crate::failure::{Code, Failure};
use crate::ground::{Wall, Way};

/// A client that holds the key `key`, whose letters `carrier` takes to a node,
/// and that believes the committees of the charters `texts` alone.
pub(super) async fn joined(
    carrier: Arc<dyn Carrier>,
    key: &str,
    texts: &[String],
) -> Result<Client<Way, Wall>, Failure> {
    let anchors = Anchors::parse(texts)?;
    if anchors.is_empty() {
        return Err(unfit(&"a client that writes letters goes by charters"));
    }
    let secret = key.parse::<SecretText>().map_err(|error| unfit(&error))?;
    let secret = secret.secret();
    let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
    let mail = Mail::new(&secret, &caller, (carrier, Wall::default()));
    let mail = mail.map_err(|error| Failure::new(Code::Io, &error))?;
    let client = Client::new(mail, Wall::default(), BTreeMap::new(), origin()?);
    let client = anchors.give(client.signing(caller));
    // A key that nobody lets in is told of at once, and a committee that does
    // not answer now may by the first call.
    if !client.follow_on().await
        && let Some(barred) = client.barred().await
    {
        return Err(oleaph_join::Error::Unreached(barred).into());
    }
    Ok(client)
}
