# Copies outside the cluster

`oleaph keeper` copies [buckets](storage.md), or the archive of a whole cluster, to places outside
it: S3 buckets (Backblaze B2, Storj, Fil One and others), Filecoin, or a directory. One such place
and a key file are enough to get everything back after the cluster is gone.

The keeper is a program of its own that the owner of the buckets runs. The operators of the nodes
need no account at the place, no access keys and no encryption key.

## Copy buckets

```sh
# Make the encryption key. Nothing can be brought back without it: keep it in another place as well.
oleaph seal keep.seal
# The places, one on each line: `<name> <URL or directory> [<access key file>] [every <minutes>]`.
cat > places <<'END'
b2  https://s3.us-west-004.backblazeb2.com/my-bucket/oleaph  b2.key
nas /mnt/nas/oleaph
END
# Say which bucket goes where. Without `at`, this shows where it goes and what the copies hold.
oleaph keep photos at b2 at nas --dir client --peer 1=127.0.0.1:7001,$K1
# Keep copying, every hour unless told. With --once it copies once, and fails if a place could not be written.
oleaph keeper places --seal keep.seal --every 30 --dir client --peer 1=127.0.0.1:7001,$K1
```

- An access key file holds `<id> <secret> [<region>]`. The key needs no permission to delete.
  Without it, whoever takes over the keeper cannot delete earlier copies.
- Use at least two places, from different companies. What one lost is filled in from the other.
- `every` after a place has the keeper leave it alone until that many minutes passed.
- With every round the keeper reads some of each copy back and repairs what is missing or damaged.
  It reads a copy of up to 480 MiB in full every 30 days. Of a larger one it samples 480 places in
  30 days, which finds a loss of 1% with a probability of 99%.
- A copy is not a snapshot of one moment. If an object changes while the copy is made, the copy has
  either the old or the new version of it.
- Old copies stay, and take space, until you [remove them](#remove-old-copies).
- Files that are mostly outdated, and small ones, are read from the cluster and packed again from
  time to time, at least every 30 days.

## Copy to Filecoin

Files can go to a Filecoin provider directly. A chain checks every day that the provider still has
them.

```sh
# filecoin://<mainnet or calibration>/<provider id>/<a name of your choice>
echo 'fil filecoin://mainnet/4/photos fil.key' >> places
# The key file holds `<address that pays> [<key>] [<URL of a node of the chain>]`.
```

- First deposit USDFC in Filecoin Pay from the paying account, and approve
  `FilecoinWarmStorageService`, for example with the
  [Synapse SDK](https://github.com/FilOzone/synapse-sdk).
- Rather than the account's own key, use a session key that may only create data sets and add
  files. It can move no money and delete no copy. `oleaph prune` also needs the permission to
  delete. Without any key the place is read only.
- Each upload costs a fee, so this place is written once a day unless `every` says otherwise.
- When the deposit runs out within 60 days, the keeper says so every round. About 30 days after
  payment stops, the provider may delete the files.
- The provider gives files to anyone. They are encrypted, but their size and time show.
- An `--archive` cannot go to Filecoin directly: it has too many small files.

## Watch the copies

The cluster runs on when the keeper stops. The `--metrics` page of the node that leads the bucket's
shard shows how old the copies are:

| Metric | Meaning |
| --- | --- |
| `oleaph_bucket_copy_asked{namespace,bucket,place}` | 1 for each place that a bucket is to be copied to |
| `oleaph_bucket_copied_timestamp_seconds{namespace,bucket,place}` | the moment that the last copy there holds |

Alerts for a keeper that runs every hour, at three times its interval. Write another one for places
that are copied to once a day:

```yaml
- alert: OleaphCopyBehind
  expr: time() - max by (namespace, bucket, place) (oleaph_bucket_copied_timestamp_seconds) > 3 * 3600
- alert: OleaphCopyMissing
  expr: oleaph_bucket_copy_asked unless on (namespace, bucket, place) oleaph_bucket_copied_timestamp_seconds
  for: 3h
```

## Check and move copies

Neither command opens the files, so neither needs the encryption key. Places may charge for what is
read.

```sh
# Read every file, and fail if one is damaged. --mend repairs it from another place.
oleaph check places --mend
# Copy what b2 has to nas, earlier moments included. If it stops half way, run it again.
oleaph carry places from b2 to nas
```

- To change places, add the new one to `places`, `carry` the copies there, and run `oleaph keep`
  with the new list. What the old place has stays there.
- `check` does not notice a file that is gone altogether. `carry` puts it back if another place has
  it.

## Remove old copies

```sh
# Remove what no moment of the last 90 days needs. --days changes that.
oleaph prune places.prune --seal keep.seal
```

- Run it about once a month. It needs an access key that may delete: keep that key in a file of its
  own, here `places.prune`, best on another machine than the keeper.
- The last copy always stays, however old, also that of a deleted bucket.
- Where there is something to remove, it first waits four hours for copies in progress to end. The
  keeper leaves that place alone meanwhile. Places are done one after another.

## Bring a bucket back

```sh
oleaph kept places --seal keep.seal
# 5ae1… at b2: photos of default, 120 objects, 734003200 bytes, as of 2026-12-25T19:00:00.000000000Z
oleaph bring 5ae1… from places --seal keep.seal --at 2026-12-25T19:00:00Z to photos \
  --dir client --peer 1=127.0.0.1:7001,$K1
```

The bucket is made if it is not there. Objects that exist are not overwritten; those that differ
are listed. If it stops half way, run it again.

## Copy the whole database

An [archive](backup.md) goes back seven days, and is lost if the place that holds it is lost. The
keeper can copy the archive too: all keys, graphs and buckets of the cluster, for as many years as
you like.

```sh
# Copy what restoring the archive's last moment takes, once a day unless told. This talks to no cluster.
# --as names the archive among others at the same places.
oleaph keeper places --seal keep.seal --archive /backup/oleaph --archive-seal archive.seal --as tokyo
# To restore, first bring the copy to a new place, as an archive.
oleaph kept places --seal keep.seal
# 77c0… at b2: the archive of tokyo, 412 files, 734003200 bytes, as of 2026-12-26T03:00:00.000000000Z
oleaph bring 77c0… from places --seal keep.seal --at 2026-12-26T03:00:00Z --archive restored/
# it gives back 2026-12-26T02:58:11.000000000Z to 2026-12-26T03:00:00.000000000Z
oleaph run … --restore restored/ --at 2026-12-26T03:00:00Z
```

- Only the moments that were copied come back. For one in between, use the archive while it still
  has it.
- What the last copy already has is not sent again. To keep ten years, prune with `--days 3650`.
- Copies are sealed with `keep.seal`, so restoring needs no `archive.seal`. `--archive-seal` on
  `oleaph bring` seals the restored archive again.
- If the archive is too damaged for a complete copy, none is made, the keeper reports the failure,
  and the earlier copies stay. If the archive's own check found it `unsound`, the copy is made and
  the keeper says so.
- `oleaph bring` fails if any file is missing. Try a restore on another machine now and then, all
  the way to `--restore`.
- Members of a `bft` committee each copy their own archive, under an `--as` of their own, and
  [restore](backup.md#restore-a-bft-namespace) from the place they brought it to.
