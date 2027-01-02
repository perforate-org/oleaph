# Backup and restore

A node with `--archive` sends what was committed to an archive every ten seconds, or sooner under
many writes. From the archive you can start a new cluster as things were at any moment it covers,
after a mistaken write or after losing every node. The running cluster is never rolled back, so
choosing the wrong moment loses nothing.

```sh
# Give every node the same archive: a directory …
oleaph run … --archive /backup/oleaph --metrics 127.0.0.1:9100
# … or an S3 bucket. The file holds `<id> <secret> [<region>]`.
oleaph run … --archive https://s3.example.com/backups/oleaph --archive-keys s3.key

# Show the moments it can give back.
oleaph archive /backup/oleaph
# Start a new cluster from one of them.
oleaph run --id 1 --dir new1 --listen 127.0.0.1:7001 --restore /backup/oleaph --at 2026-12-23T15:00:00+09:00
```

- Put the archive where all nodes reach it, on a machine that is none of them.
- It goes back seven days, or as many as `--archive-days <n>` says. Older files are removed every
  hour.
- The new cluster is one node with every shard. Add others with `add` and `promote`
  ([Running a cluster](cluster.md#add-and-remove-nodes)), and give it another archive.
- Writes do not wait for the archive. If all nodes are lost at once, so are about the last ten
  seconds.
- **The archive holds your data as it is.** If others can read the place, seal it.

To keep copies for longer than days, or somewhere else as well, see
[Copies outside the cluster](copies.md).

## Seal the archive

With `--archive-seal` nodes encrypt the files before they send them. Whoever keeps the archive
cannot read it, and changes show when it is checked or restored.

```sh
# Make a key file, and put the same one on every node.
oleaph seal archive.seal
oleaph run … --archive /backup/oleaph --archive-seal archive.seal
# Pass it to look at the archive, and to restore from it.
oleaph archive /backup/oleaph --archive-seal archive.seal
```

- **Without the key file the archive cannot be restored, ever.** Make a recovery key, below.
- Start sealing with an empty archive. An archive that was started without a seal cannot be sealed
  later.
- The sizes, the number and the times of the files, and the ids of shards, still show. Sealing does
  not stop anyone from deleting files or putting old ones back: have the place forbid both.

### A recovery key

A recovery key stays offline, neither on a node nor with the archive. Nodes add copies of the
sealing keys to the archive that only the recovery key opens. It stays valid when the sealing keys
change.

```sh
# With --split 2/3 it comes in three files, of which any two will do. It need not be split.
oleaph recovery safe --archive-seal archive.seal --split 2/3
# If the key file is lost, get it back from the archive.
oleaph recover /backup/oleaph --recovery safe.1 --recovery safe.3 --to archive.seal
```

1. Give `safe.1` to `safe.3` to different people or places, and delete them here. They can be
   printed and typed in again: a typing mistake is found.
2. `archive.seal` got a new line. Copy it to all nodes and restart them.
3. Once the archive was written to, and every three months or so, try `oleaph recover` into another
   file and see that `oleaph archive` works with it. Then delete that file and the copies of the
   key.

If the recovery key leaks, treat the archive as read. Make a new one, delete the old `recovery`
line from `archive.seal`, and change the sealing key too.

### Change the sealing key

The nodes keep archiving during every step.

1. Run `oleaph seal archive.seal` again. It adds a new key at the end.
2. Copy the file to all nodes, and restart them one by one.
3. Move the line of the new key to the front, copy, and restart again. Nodes now seal with it.
4. Wait ten minutes or more, and run `oleaph reseal /backup/oleaph --archive-seal archive.seal`,
   which seals the older files with the new key.
5. When it prints `the other keys can go`, delete the old lines.

## Watch the archive

The database keeps running when the archive fails. Watch it on the `--metrics` page:

| Metric | Meaning |
| --- | --- |
| `oleaph_archive_sent_timestamp_seconds` | when the last round began that sent all of the node's part; it stands still when rounds fail or hang |
| `oleaph_archive_rounds_total{result}` | rounds sent: `ok` or `failed` |
| `oleaph_archive_checks_total{result}` | tests of whether the archive can be restored: `sound`, `unsound` if some moments cannot, `failed` if the test could not run |
| `oleaph_archive_trims_total{result}` | removals of old files: `ok` or `failed` |

Alerts for Prometheus:

```yaml
- alert: OleaphArchiveBehind
  expr: time() - oleaph_archive_sent_timestamp_seconds > 300
- alert: OleaphArchiveUnsound
  expr: increase(oleaph_archive_checks_total{result="unsound"}[1h]) > 0
```

`oleaph archive` shows which moments are `unsound`.

## Restore what another release wrote

A release refuses an archive of one that it does not
[go together with](install.md#which-versions-go-together). So nodes put the program that they run into
the archive as well, one for each kind of machine. Take it out, and restore with it:

```sh
# Show the programs. The one that ran last is at the end.
oleaph program /backup/oleaph
# Take out the last that ran on a machine like this one, and check it before you run it.
oleaph program /backup/oleaph --to old-oleaph
gh attestation verify old-oleaph --repo perforate-org/oleaph
./old-oleaph run --id 1 --dir new1 --listen 127.0.0.1:7001 --restore /backup/oleaph --at 2026-12-23T15:00:00+09:00
```

- Every release takes programs out, whichever put them there. `--sha256 <hash>` takes another than the
  last, by the start of its hash.
- **Check where the program is from.** Whoever can write to the archive could have put another one
  there. The [GitHub CLI](https://cli.github.com) knows those that were released. For one that you
  built, compare the hash that is shown with the one you noted.
- If the archive is sealed, give `--archive-seal archive.seal`. Without a seal you need no Oleaph to
  take a program out: it is a Zstandard file in the folder `program`.
- A program that no node runs any more stays as long as the moments do. The last one always stays.
- A node that was built without `--release` does not put its program there, as it is too long.

## Try a new release on the archive

Before you update the nodes, let the new release do again all that is in the archive. It says whether
each step comes to the same as it did then. The cluster goes on meanwhile, and nothing in the archive
changes.

```sh
oleaph replay /backup/oleaph --charter ledger.charter
```

- Give the charter of every `bft` space. What comes of its shards has to be what their committee
  signed. What comes of other shards has to be what the archive has of them, which it notes now and
  then.
- It ends with an error that names the first step that differs. Then do not update, and
  [tell us](https://github.com/perforate-org/oleaph/issues).
- To compare every step, have both releases print what each comes to with `--each`. The two outputs
  have to be the same:

```sh
oleaph program /backup/oleaph --to old-oleaph
diff <(./old-oleaph replay /backup/oleaph --each) <(oleaph replay /backup/oleaph --each)
```

It takes the memory that the data takes, and about the time that the steps took the processor. If the
archive is sealed, give `--archive-seal archive.seal`.

## Restore a bft space

To take back one space that [shares its shard](shared-shards.md#take-a-space-back), its owner needs
one command. This section is about a whole shard.

The members of a committee each keep an archive of their own. A restore starts a new space.

1. Each operator takes the state out of their own archive. It is checked against the old charter,
   so nobody has to trust another member.

   ```sh
   oleaph rewind /backup/oleaph --charter old.charter --at 2026-12-23T15:00:00+09:00 --to restored/
   ```

2. The operators compare the line `restored <hash>` that it prints. It should be the same for all.
3. Write a new charter with that line in it, and with another shard id than before.
4. Put the charter into `restored/`, and have every member start with it as `--bft`.

Shards that [spaces share](shared-shards.md) are taken out one by one. For one that was started with
`like`, and so has no charter, pass the charter of the shard beside it, and `--shard <id>`. It works
for any moment at which that shard already knew the other. How the spaces go on there is
[below](#replace-a-shared-shard).

If the space had split and one member's archive does not cover all of it, pass the archives of
several. The [registry](bft.md#the-registry) cannot be restored; start with an empty one.

### Replace a shared shard

When a [shared shard](shared-shards.md) lost too many members to go on, its spaces can go on in
another that is started from the archive. The directory leads them there once more than two thirds of
its operators signed for it. Clients need no change, and the owners of the spaces do nothing. Here
shard 91 is gone, 93 takes its place, and 90 is the directory.

1. Make sure that no member of shard 91 runs any more. Clients that were led there before would still
   write to it, and those writes would be lost.
2. Take the state out of the archive, compare the hash, and start the new shard, as above. Its
   charter needs the `shared` line of shard 91, with the same directory.
3. Have the committee of shard 93 accept the directory's `vouchers`, and run `tenant 90 stand 93`, as
   for [any shared shard](shared-shards.md#set-it-up). Do not `share` it.
4. Write a file for `amend` with a `replace` line. `vouchers` on a node of shard 93 prints the
   `<domain>`: it is the last word of the line `peer 93 …`.

   ```text
   shard 90
   serial 4
   replace 91 93 <domain>
   ```

5. Each operator of the directory checks that the charter of shard 93 has the hash that their own
   `oleaph rewind` prints, or the one that an operator of shard 91 whom they trust tells them.
   Then they run `consent` on the file. Add the lines that it prints, and run `amend`.

The directory's nodes do the rest within a minute or so. `tenants 90` lists where each space is:

- A space that was on shard 91 is as it was at the moment you chose. What was written later is lost.
- One that was opened later is there, but empty.
- One that had moved to shard 91 later is `lost`. Its owner can erase it and open it again.
- One that had left is untouched, and its old copy on shard 93 is deleted.

A replacement cannot be taken back, and the id 91 cannot be used again.
