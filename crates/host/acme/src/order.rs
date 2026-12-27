//! One certificate, from the order to the file.

use instant_acme::{
    Account, AuthorizationStatus, ChallengeType, Identifier, NewOrder, OrderStatus, RetryPolicy,
};
use oleaph_tls::Proof;
use rcgen::{CertificateParams, CustomExtension, DistinguishedName, KeyPair};

use crate::pem::Pem;
use crate::shelf::Shelf;
use crate::term::Term;
use crate::{Error, MAKING};

/// An order for the certificate of a name.
pub(crate) struct Order<'issuer> {
    name: &'issuer str,
    /// Keeps what the authority is to be shown of who runs it.
    shelf: &'issuer Shelf,
}

impl<'issuer> Order<'issuer> {
    pub(crate) const fn new(name: &'issuer str, shelf: &'issuer Shelf) -> Self {
        Self { name, shelf }
    }

    /// What the authority of `account` makes, to replace the certificate of
    /// the term `before`, if there is one.
    pub(crate) async fn fulfilled(
        &self,
        account: &Account,
        before: Option<&Term>,
    ) -> Result<Pem, Error> {
        let patience = RetryPolicy::new().timeout(MAKING);
        let names = [Identifier::Dns(self.name.to_owned())];
        let mut asked = NewOrder::new(&names);
        if let Some(id) = before.and_then(Term::id) {
            asked = asked.replaces(id.clone());
        }
        let mut order = account.new_order(&asked).await?;
        self.prove(&mut order).await?;
        let status = order.poll_ready(&patience).await?;
        if status != OrderStatus::Ready {
            return Err(unproven(&mut order).await);
        }
        let key = KeyPair::generate()?;
        let mut wanted = CertificateParams::new([self.name.to_owned()])?;
        wanted.distinguished_name = DistinguishedName::new();
        order
            .finalize_csr(wanted.serialize_request(&key)?.der())
            .await?;
        let chain = order.poll_certificate(&patience).await?;
        Ok(Pem::new(format!("{}{chain}", key.serialize_pem())))
    }

    /// Has the authority look who runs the name of `order`.
    async fn prove(&self, order: &mut instant_acme::Order) -> Result<(), Error> {
        let mut asked = order.authorizations();
        while let Some(asked) = asked.next().await {
            let mut asked = asked?;
            // It may have looked for an order before.
            if asked.status == AuthorizationStatus::Valid {
                continue;
            }
            let mut challenge = asked
                .challenge(ChallengeType::TlsAlpn01)
                .ok_or_else(|| Error::Unproven("it does not look over TLS".to_owned()))?;
            let digest = challenge.key_authorization().digest();
            self.shelf.prove(self.name, digest.as_ref()).await?;
            challenge.set_ready().await?;
        }
        Ok(())
    }
}

/// What shows the authority that looks who runs `name` the `digest`: the
/// certificate it asks for (RFC 8737, 3).
pub(crate) fn proof(name: &str, digest: &[u8]) -> Result<Proof, Error> {
    let key = KeyPair::generate()?;
    let mut proof = CertificateParams::new([name.to_owned()])?;
    proof.custom_extensions = vec![CustomExtension::new_acme_identifier(digest)];
    let proof = proof.self_signed(&key)?;
    let (chain, key) = (proof.pem(), key.serialize_pem());
    Ok(Proof::new(chain.as_bytes(), key.as_bytes())?)
}

/// Why the authority refused `order`: what it says of its last look.
async fn unproven(order: &mut instant_acme::Order) -> Error {
    let mut asked = order.authorizations();
    while let Some(Ok(asked)) = asked.next().await {
        let mut said = asked.challenges.iter().filter_map(|one| one.error.as_ref());
        if let Some(said) = said.next() {
            return Error::Unproven(said.to_string());
        }
    }
    Error::Unproven("it does not say why".to_owned())
}
