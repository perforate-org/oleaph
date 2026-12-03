//! A client's session: one transaction across every shard its operations
//! touch, run from the command line.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use oleaph_client::{Across, Client, Coordinator, Signer, Transacted};
use oleaph_crypto::KeyPurpose;
use oleaph_meta::NamespaceName;
use oleaph_net::{Endpoint, Quic, Wall};
use oleaph_shard::NamespaceId;

use crate::NodeError;
use crate::args::{Op, Session};
use crate::charter::Charter;
use crate::secret;

/// Runs `session` as one transaction and says what it read and how it
/// came out.
///
/// # Errors
///
/// When the secret cannot be read or the endpoint cannot start, no node
/// tells where the shards are, or an operation fails.
pub async fn run(session: &Session) -> Result<String, NodeError> {
    let (secret, _) = secret::load_or_create(session.dir())?;
    let first = session.peers().first().map(|(_, peer)| peer.addr());
    let endpoint = Endpoint::bind(local(first), &secret, BTreeMap::new())?;
    let entry = session.peers().iter().cloned().collect();
    // Writes to a Byzantine fault tolerant shard are signed with the
    // caller key, so that no node can change them or write as this
    // client.
    let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
    let mut client =
        Client::new(endpoint.transport(), Wall::default(), entry, origin()?).signing(caller);
    if let Some(registry) = session.registry() {
        client = Charter::read(registry)?.finding(client);
    }
    // A client that finds namespaces in the registry needs no node to map
    // the shards.
    if !client.learn().await && session.registry().is_none() {
        return Err(NodeError::Unreached);
    }
    let mut txn = Coordinator::new(&client).begin(id(&client, session, session.namespace()).await?);
    let mut steps = Vec::new();
    for (namespace, op) in session.ops() {
        steps.push((id(&client, session, namespace).await?, op));
    }
    // Leave the registry gives to mix the namespaces the steps name.
    let named: BTreeSet<NamespaceId> = steps.iter().map(|(namespace, _)| *namespace).collect();
    for one in &named {
        for other in named.range(one..).skip(1) {
            if let Some(mixed) = client.mixed(*one, *other) {
                txn.admit(mixed);
            }
        }
    }
    let mut shown = apply(&mut txn, &steps).await?;
    let outcome = match txn.commit().await {
        Transacted::Committed(version) => format!("committed at {version}"),
        Transacted::Aborted => "aborted: try again".to_owned(),
        Transacted::Rejected => "rejected".to_owned(),
        Transacted::Unknown | _ => "unknown: it may or may not have taken effect".to_owned(),
    };
    shown.push_str(&outcome);
    Ok(shown)
}

/// The namespace named `name`, as `client` learned the namespaces, or
/// else as it finds it in the registry `session` names.
async fn id(
    client: &Client<Quic, Wall>,
    session: &Session,
    name: &NamespaceName,
) -> Result<NamespaceId, NodeError> {
    if let Some(id) = client.namespace(name) {
        return Ok(id);
    }
    let found = match session.registry() {
        Some(_) => client.learn_named(name).await,
        None => None,
    };
    found.ok_or_else(|| NodeError::NoNamespace(name.clone()))
}

/// Applies `steps`, each an operation on a key of a namespace, to `txn`,
/// and shows each value read, one per line.
async fn apply(
    txn: &mut Across<'_, Client<Quic, Wall>>,
    steps: &[(NamespaceId, &Op)],
) -> Result<String, NodeError> {
    let mut shown = String::new();
    for (namespace, op) in steps {
        let namespace = *namespace;
        match op {
            Op::Get(key) => {
                let value = txn.get_in(namespace, key).await?;
                let value = value.map_or_else(
                    || "(none)".to_owned(),
                    |value| String::from_utf8_lossy(&value).into_owned(),
                );
                let _infallible = writeln!(shown, "{} = {value}", String::from_utf8_lossy(key));
            }
            Op::Put(key, value) => txn.put_in(namespace, key, value.clone()).await?,
            Op::Delete(key) => txn.delete_in(namespace, key).await?,
        }
    }
    Ok(shown)
}

/// Where a client binds to reach `peer`: any port, on any address of the
/// peer's family.
fn local(peer: Option<SocketAddr>) -> SocketAddr {
    let any = match peer {
        Some(SocketAddr::V6(_)) => Ipv6Addr::UNSPECIFIED.into(),
        Some(SocketAddr::V4(_)) | None => Ipv4Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(any, 0)
}

/// A number no other client of the cluster picks, but by chance.
pub(crate) fn origin() -> Result<u64, NodeError> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::{local, origin};

    #[test]
    fn a_client_binds_in_the_family_of_its_peer() {
        let v6: SocketAddr = "[::1]:7000".parse().unwrap();
        let v4: SocketAddr = "127.0.0.1:7000".parse().unwrap();
        assert_eq!(local(Some(v6)), "[::]:0".parse().unwrap(), "v6");
        assert_eq!(local(Some(v4)), "0.0.0.0:0".parse().unwrap(), "v4");
        assert_eq!(local(None), "0.0.0.0:0".parse().unwrap(), "none");
    }

    #[test]
    fn origins_differ() {
        assert_ne!(origin().unwrap(), origin().unwrap(), "random");
    }
}
