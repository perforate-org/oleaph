//! A catalog in the keys of a simulated cluster whose namespace is split
//! in the middle of a bucket: puts, the If-None-Match refusal, a listing
//! that reads across the split, and a bucket removed once empty.

use std::time::{Duration, UNIX_EPOCH};

use oleaph_objects::{BucketName, Catalog, Keys, Listing, ObjectKey, Refused, Upload, When};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use openraft_rt_sim::SimRuntime;

#[test]
fn a_catalog_keeps_its_objects_across_a_split() {
    SimRuntime::with_seed(7).block_on(async {
        let mut cluster = Cluster::start(5, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        // The second shard starts at the bucket's key "m".
        assert_eq!(
            cluster.split(b"objects/notes/k/m").await,
            Outcome::Acked,
            "split"
        );
        cluster.settle().await.unwrap();
        let catalog = Catalog::new(Keys::of(&cluster, NamespaceId::DEFAULT));
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let notes: BucketName = "notes".parse().unwrap();
        catalog.create(&notes, now).await.unwrap();
        assert_eq!(
            catalog.create(&notes, now).await,
            Err(Refused::BucketExists)
        );

        for name in ["a", "k/1", "k/2", "m", "z"] {
            let key: ObjectKey = name.parse().unwrap();
            let upload = Upload::of(name.as_bytes().to_vec());
            let _entry = catalog
                .put((&notes, &key), upload, When::Absent, now)
                .await
                .unwrap();
        }
        let z: ObjectKey = "z".parse().unwrap();
        let again = catalog
            .put((&notes, &z), Upload::of(Vec::new()), When::Absent, now)
            .await;
        assert_eq!(again, Err(Refused::Precondition), "If-None-Match");

        let listed = catalog
            .list(&notes, Listing::all().split_at("/"))
            .await
            .unwrap();
        let names: Vec<&str> = listed
            .objects()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["a", "m", "z"], "both shards, in order");
        assert_eq!(listed.prefixes(), ["k/".to_owned()]);
        let got = catalog.get(&notes, &z).await.unwrap();
        assert_eq!(got.size(), 1);

        assert_eq!(catalog.remove(&notes).await, Err(Refused::BucketNotEmpty));
        for (name, _) in catalog
            .list(&notes, Listing::all())
            .await
            .unwrap()
            .objects()
        {
            catalog.delete(&notes, name).await.unwrap();
        }
        catalog.remove(&notes).await.unwrap();
        assert!(catalog.buckets().await.unwrap().is_empty());
        cluster.shutdown().unwrap();
    });
}
