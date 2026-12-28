//! What the console asks of keys whose shards this node does not lead, asked
//! of the nodes that do, as a client does.

use oleaph_client::{Direct, Hit, Quality, Search};
use oleaph_shard::SpaceId;
use oleaph_storage::WriteBatch;

use crate::Net;

/// The value of `key` in `space`, as the console shows it.
pub(crate) async fn get(net: Net<'_>, space: SpaceId, key: &str) -> String {
    let client = crate::client(net);
    let _learned = client.learn().await;
    match Direct::new(&client).get(space, key.as_bytes()).await {
        Ok(Some(value)) => crate::console::one_line(&value),
        Ok(None) => "(none)".to_owned(),
        Err(error) => format!("error: {error}"),
    }
}

/// Writes `batch` to `space`: the version it wrote, as the console shows
/// it.
pub(crate) async fn write(net: Net<'_>, space: SpaceId, batch: WriteBatch) -> String {
    let client = crate::client(net);
    let _learned = client.learn().await;
    match Direct::new(&client).write(space, batch).await {
        Ok(version) => format!("ok: {version}"),
        Err(error) => format!("error: {error}"),
    }
}

/// The `most` passages of `space` that best match `query`, as the leaders of
/// its shards indexed them, or why there are none.
pub(crate) async fn search(
    net: Net<'_>,
    space: SpaceId,
    query: &str,
    most: u16,
) -> Result<Vec<Hit>, String> {
    let client = crate::client(net);
    let _learned = client.learn().await;
    Direct::new(&client)
        .search(space, &Search::new(query, most), Quality::Fast)
        .await
        .map_err(|error| error.to_string())
}
