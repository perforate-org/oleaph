# What backs the promises

<!-- Written by docs/check.sh --update. Do not edit. -->

These pages promise things. Here is what each promise rests on:

- **Proof**: a computer checked a proof that covers every case. What the proof takes for granted is
  in [`lean`](../lean/README.md).
- **Model**: tools looked for a counterexample in a [model](../specs/README.md) of the protocol,
  with a few nodes and a few steps. The model is not the code.
- **Test**: a test of the code checks examples.
- **Nothing yet**: the promise is what Oleaph is meant to do, and nothing here shows that it does.

A promise can say more than what backs it. The links show what was checked exactly. Only the pages
below are covered so far.

## [Architecture](architecture.md)

| Promise | Backed by |
| --- | --- |
| The leader sends an entry while its own disk still writes it, and commits once a majority of the disks hold it. | Model: [`durability`](../specs/raft/raft.qnt); Test: [`the_leader_commits_with_two_follower_disks_before_its_own`](../crates/replication/cft/src/core/tests.rs); Test: [`the_leader_sends_before_its_disk_holds_the_entry`](../crates/replication/cft/src/core/tests.rs) |
| New nodes catch up as learners before they vote. | Test: [`a_new_node_votes_only_after_it_caught_up_and_then_counts_in_the_quorum`](../crates/checks/sim/tests/sim/layout/membership.rs) |
| a superquorum of the voters records a write as the leader appends it, and the client has its answer after one round trip | Test: [`a_write_a_superquorum_recorded_in_the_leaders_term_is_done_in_one_round`](../crates/access/client/src/direct/tests.rs); Test: [`a_write_on_the_fast_path_takes_one_round_trip`](../crates/checks/sim/tests/sim/fast.rs) |
| With `3f + 1` members, the shard stays correct even if `f` of them fail or lie. | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean); Test: [`a_lying_member_cannot_break_serializability`](../crates/checks/sim/tests/sim/byzantine.rs) |
| a client can check an answer against `f + 1` signatures | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt) |
| Vote keys change every epoch and the old ones are deleted. | Model: [`oneLine`](../specs/tenure/tenure.qnt) |
| a write signed for one cluster applies in no other | Test: [`a_signed_write_speaks_for_its_key_in_its_shard_alone`](../crates/access/client/src/signed.rs); Test: [`what_is_signed_for_one_cluster_applies_in_no_other`](../crates/replication/bft/src/replica/ledger/tests/replays.rs) |
| know each other by their public keys | Test: [`only_trusted_keys_get_through_and_only_as_themselves`](../crates/net/tests/quic.rs) |
| exchange keys with X25519MLKEM768 only | Test: [`a_classical_key_exchange_is_refused`](../crates/net/src/tls.rs); Test: [`replicas_agree_on_the_post_quantum_key_exchange`](../crates/net/src/tls.rs) |
| every replica cuts the state at the same key, and the right half becomes a new shard with the same members | Test: [`both_halves_keep_their_keys_and_take_writes`](../crates/checks/sim/tests/sim/layout/splits.rs) |
| A node that missed the split opens an empty replica when it hears from the new shard, and gets its state from the leader. | Test: [`a_node_that_missed_the_split_comes_to_hold_both_halves`](../crates/checks/sim/tests/sim/layout/splits.rs) |
| A replica moves to another node by joining as a learner, catching up, voting, and only then replacing the old one. | Test: [`a_replica_moves_and_the_registry_follows`](../crates/checks/sim/tests/sim/layout/placement.rs) |
| it checks whether anything read was written since, and commits or aborts | Test: [`a_transaction_aborts_when_a_key_appears_in_a_range_it_scanned`](../crates/storage/src/state/tests.rs); Test: [`a_transaction_aborts_when_a_key_it_read_changed`](../crates/storage/src/state/tests.rs) |
| Every replica decides alike. | Model: [`stateMachineSafety`](../specs/raft/raft.qnt) |
| This is the moment the transaction commits. | Model: [`primaryDecides`](../specs/txn/txn.qnt) |
| If there is no decision yet, the primary aborts the transaction. | Test: [`whoever_runs_into_a_lock_past_its_deadline_resolves_it`](../crates/checks/sim/tests/sim/locks.rs) |
| It cannot make shards decide differently. | Model: [`atomic`](../specs/txn/txn.qnt) |
| Once all shards refuse, they delete the decisions from before that point. | Test: [`every_shard_is_fenced_before_any_forgets`](../crates/access/client/src/across/collect.rs); Test: [`decisions_long_past_their_deadline_are_forgotten`](../crates/checks/sim/tests/sim/locks.rs) |
| A `Prepare` that arrives late is refused, so it cannot bring a lock back. | Test: [`behind_the_fence_nothing_is_prepared_or_decided_and_decisions_are_forgotten`](../crates/storage/tests/two_phase.rs) |
| Committed transactions are **serializable**. | Model: [`serializable`](../specs/txn/txn.qnt); Test: [`committed_transactions_are_serializable`](../crates/checks/sim/tests/sim/isolation.rs) |
| a failure repeats from its seed | Test: [`the_same_seed_replays_the_same_run`](../crates/checks/sim/tests/sim/simulation.rs) |

## [Backup and restore](backup.md)

| Promise | Backed by |
| --- | --- |
| A node with `--archive` sends what was committed to an archive every ten seconds, or sooner under many writes. | Test: [`a_round_comes_every_ten_seconds_or_once_much_waits`](../crates/node/src/chores/archive.rs) |
| you can start a new cluster as things were at any moment it covers | Model: [`restores`](../specs/snapshot/snapshot.qnt); Test: [`an_archive_restores_as_a_new_cluster_as_of_a_moment`](../crates/node/tests/console/archive.rs) |
| It goes back seven days, or as many as `--archive-days <n>` says. | Test: [`an_archive_is_looked_at_alone`](../crates/node/src/args/tests.rs); Test: [`a_trim_leaves_what_the_moments_kept_need`](../crates/node/src/charter/chronicle.rs) |
| Older files are removed every hour. | Test: [`old_files_are_removed_every_hour`](../crates/node/src/chores/archive.rs) |
| Whoever keeps the archive cannot read it, and changes show when it is checked or restored. | Test: [`a_file_that_was_changed_moved_or_never_sealed_is_damaged`](../crates/node/src/args/archival/sealed.rs); Test: [`whoever_keeps_the_files_sees_neither_what_they_hold_nor_its_hash`](../crates/node/src/args/archival/sealed.rs) |
| **Without the key file the archive cannot be restored, ever.** | Test: [`a_sealed_archive_restores_with_its_key_alone_even_once_lost`](../crates/node/tests/console/archive.rs) |
| An archive that was started without a seal cannot be sealed later. | Test: [`a_file_that_was_changed_moved_or_never_sealed_is_damaged`](../crates/node/src/args/archival/sealed.rs) |
| Nodes add copies of the sealing keys to the archive that only the recovery key opens. | Test: [`a_recovery_key_opens_the_copies_made_for_it`](../crates/disk/seal/src/recovery.rs) |
| It stays valid when the sealing keys change. | Test: [`the_keys_come_back_from_the_archive_with_enough_shares`](../crates/node/src/args/archival/recovery.rs) |
| With --split 2/3 it comes in three files, of which any two will do. | Test: [`a_key_reads_back_whole_or_from_enough_shares`](../crates/disk/seal/src/recovery.rs) |
| If the key file is lost, get it back from the archive. | Test: [`the_keys_come_back_from_the_archive_with_enough_shares`](../crates/node/src/args/archival/recovery.rs); Test: [`a_sealed_archive_restores_with_its_key_alone_even_once_lost`](../crates/node/tests/console/archive.rs) |
| a typing mistake is found | Test: [`a_miscopied_text_is_found_out`](../crates/disk/seal/src/recovery.rs) |
| It adds a new key at the end. | Test: [`a_new_key_goes_to_the_end_of_the_file`](../crates/node/src/args/archival/key.rs) |
| which seals the older files with the new key | Test: [`a_new_key_takes_over_from_an_old_one`](../crates/node/src/args/archival/sealed.rs) |
| The database keeps running when the archive fails. | Test: [`a_node_tells_how_its_archiving_goes`](../crates/node/tests/console/archive.rs) |
| it stands still when rounds fail or hang | Test: [`a_node_tells_how_its_archiving_goes`](../crates/node/tests/console/archive.rs) |
| A restore starts a new space. | Test: [`a_bft_space_starts_again_as_a_new_one_as_of_a_moment`](../crates/node/tests/console/archive.rs) |
| It is checked against the old charter, so nobody has to trust another member. | Test: [`a_bft_space_starts_again_as_a_new_one_as_of_a_moment`](../crates/node/tests/console/archive.rs) |
| It should be the same for all. | Test: [`every_member_of_a_committee_goes_back_to_the_same_state`](../crates/node/tests/console/archive.rs) |
| If the space had split and one member's archive does not cover all of it, pass the archives of several. | **Nothing yet.** A test starts a space that had split again from one archive that covers all of it, and none from the archives of several. |

## [Byzantine fault tolerant spaces](bft.md)

| Promise | Backed by |
| --- | --- |
| With `3f + 1` members, the data stays correct | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean) |
| available even if up to `f` of them stop, lie or sign two different things | **Nothing yet.** Whether a shard always goes on deciding while a member lies is being studied. |
| The last word of a `member` line is the operator, who can have only one seat. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| The ids of the shard and of the space must be new to the meta shard | Test: [`a_chartered_space_takes_only_ids_never_handed_out`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| A node makes a new vote key for each epoch of each shard and deletes the last one, so that whoever breaks into it later cannot sign a false history in the name of an earlier committee. | Model: [`lasting`](../specs/tenure/tenure.qnt); Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_key_is_gone_once_its_epoch_is`](../crates/replication/bft/src/dag/member/keyring.rs) |
| A member that was away takes part again once a quorum of its committee has confirmed that it still decides. | Test: [`a_member_takes_the_blocks_it_was_sent_once_its_committee_says_it_stayed`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| If the committee changed meanwhile, the member follows it to the new one first. | Test: [`a_member_that_lags_takes_no_block_once_its_committee_went_on`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| A node that would keep its [archive](backup.md) longer than this does not start. | Test: [`a_node_archives_a_bft_shard_no_longer_than_its_charter_lets_it`](../crates/node/tests/console/archive.rs) |
| Once there is such a line, only the principals these lines name may write. | Test: [`only_a_writer_writes_and_a_forgery_leaves_no_trace`](../crates/replication/bft/src/replica/ledger/tests.rs) |
| It starts from the first committee in the charter, and follows the changes that each committee signed over to the next. | Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_client_given_a_charter_follows_the_committee_on_when_it_no_longer_answers`](../crates/access/client/src/client/anchor.rs) |
| Without a charter, reads and writes of the space fail. | Test: [`a_charter_makes_a_bft_space_clients_are_routed_to`](../crates/node/tests/console.rs) |
| hands it to `f + 1` members, so that no single one can change it or make up the answer | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_member_cannot_lie_about_a_write`](../crates/access/client/src/client/tests/signed.rs) |
| When a member stops, the writes it held go to another | Test: [`a_member_that_answers_nothing_for_a_while_is_handed_writes_only_now_and_then`](../crates/access/client/src/client/tests/signed.rs) |
| No more members than the faults it survives may keep their old vote key. | Test: [`a_change_lets_no_more_seats_keep_their_key_than_may_be_faulty`](../crates/replication/bft/src/committee.rs) |
| A new member starts with the same charter and catches up from the others. | Model: [`helped`](../specs/settle/settle.qnt) |
| It checks each record it reads by one member's proof, or by `f + 1` members that agree. | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_lying_member_is_outvoted`](../crates/access/client/src/client/tests.rs); Test: [`one_member_s_proof_answers_a_read`](../crates/access/client/src/client/tests.rs) |
| A record with a serial replaces the last one only if its serial is higher. | Model: [`advancing`](../specs/registry/registry.qnt); Test: [`an_operator_says_where_its_node_listens`](../crates/meta/tests/global.rs) |
| Only recorded nodes can sit on a committee, one for each operator. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| A committee that does not meet it is not recorded, except when the same members only change their keys. | Model: [`required`](../specs/registry/registry.qnt); Test: [`a_committee_meets_what_the_registry_requires`](../crates/meta/tests/global.rs); Test: [`a_committee_keeps_its_seats_when_the_registry_requires_more_of_others`](../crates/meta/tests/global/renewing.rs) |
| They draw the successor from the standby nodes that meet the requirements | Test: [`a_standby_node_that_fits_replaces_a_member`](../crates/meta/tests/global.rs) |
| endorse the change, and carry it out once a quorum agrees | Model: [`consentedTo`](../specs/registry/registry.qnt) |
| the members renew their keys when the key period ends | Test: [`the_same_committee_goes_on_under_other_keys_once_its_term_is_over`](../crates/meta/tests/global/renewing.rs) |
| A member that lost its vote key gets its seat back through the key it posted to the registry. | Model: [`seatedOnce`](../specs/registry/registry.qnt); Test: [`a_member_that_lost_its_key_goes_on_under_the_one_it_pledged`](../crates/meta/tests/global/renewing.rs) |

## [Running a cluster](cluster.md)

| Promise | Backed by |
| --- | --- |
| `oleaph key` makes the secret, or reads the one that is there, and prints the public key | Test: [`key_prints_the_same_key_every_time`](../crates/node/tests/console.rs) |
| Nodes also split shards on their own, once they grow too large (`--split-above`) | Test: [`a_node_splits_a_shard_that_outgrows_its_ceiling`](../crates/node/tests/console.rs) |
| or too busy (`--split-busier`) | Test: [`a_shard_is_busy_enough_to_split_by_writes_or_by_reads`](../crates/node/src/args/tests.rs) |
| `promote` answers `cannot vote yet` until the node has caught up. | Test: [`a_new_node_votes_only_after_it_caught_up_and_then_counts_in_the_quorum`](../crates/checks/sim/tests/sim/layout/membership.rs) |
| The same key, such as `user/1`, is different data in another space. | Test: [`a_space_holds_its_own_keys_on_every_voter`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| A shard keeps working while a majority of them run | Test: [`another_replica_leads_once_the_leader_stops`](../crates/replication/cft/src/node/tests.rs) |
| the data stays correct even if fewer than a third of them fail or lie | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean) |
| A name is 1 to 63 lowercase letters, digits and `-`. It starts with a letter and does not end with `-`. | Test: [`names_follow_the_rule`](../crates/meta/src/space.rs) |
| A `cft` space syncs every write to the disks of a majority before it answers. | Model: [`durability`](../specs/raft/raft.qnt); Test: [`every_acknowledged_write_survives_a_full_cluster_restart`](../crates/checks/sim/tests/sim/simulation.rs); Test: [`random_faults_never_lose_an_acknowledged_write`](../crates/checks/sim/tests/sim/simulation.rs) |
| a power loss of a majority in between loses it | Test: [`logs_synced_every_so_often_lose_only_what_a_power_loss_caught`](../crates/checks/sim/tests/sim/simulation.rs) |
| the leader's log holds it | Model: [`earlyApplies`](../specs/early/early.qnt); Model: [`readsSeeEarly`](../specs/early/early.qnt); Test: [`a_client_answered_early_sees_what_it_wrote`](../crates/checks/sim/tests/sim/isolation/early.rs) |
| as safe as `sync` | Model: [`doneStays`](../specs/curp/curp.qnt); Test: [`a_write_on_the_fast_path_that_was_done_stays`](../crates/checks/sim/tests/sim/fast.rs) |
| a write that only sets or removes keys, which no other touched for a while, takes one round trip | Test: [`a_write_on_the_fast_path_takes_one_round_trip`](../crates/checks/sim/tests/sim/fast.rs) |
| One transaction may span spaces of the same kind freely. | Test: [`spaces_alike_mix_freely`](../crates/access/client/src/across/tests.rs); Test: [`a_transaction_spans_spaces_alike_in_assurance`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| To span a `cft` and a `bft` space, an operator allows that pair first, with `mix <name> <name>`. | Test: [`assurances_mix_only_with_leave`](../crates/access/client/src/across/tests.rs); Test: [`pairs_given_leave_mix_and_name_spaces_there_are`](../crates/meta/src/registry.rs) |
| Such a transaction is decided on the `cft` side, so it is only as safe as that side | Test: [`a_mixed_transaction_is_decided_on_the_cft_side`](../crates/access/client/src/across/tests.rs) |
| A trusted client can read everything the node holds, but cannot take part in consensus. | Test: [`a_trusted_client_writes_and_reads_through_the_leader`](../crates/net/tests/quic.rs) |
| runs the operations it is given (`get <key>`, `put <key> <value>`, `del <key>`) as one transaction, across shards if need be | Test: [`a_trusted_client_runs_a_transaction_across_shards`](../crates/node/tests/console.rs) |
| `committed at <version>` means that the writes are final | Model: [`final`](../specs/txn/txn.qnt); Model: [`primaryDecides`](../specs/txn/txn.qnt) |
| What was decided about a transaction across shards is forgotten ten minutes after its deadline. | **Nothing yet.** Tests forget decisions some time after their deadline, and none checks that a node waits ten minutes. |

## [Sharing a shard](shared-shards.md)

| Promise | Backed by |
| --- | --- |
| `steward <principal>`: who may add shards to it | Test: [`a_steward_alone_says_which_shards_are_shared`](../crates/meta/src/space/tenants.rs) |
| The directory then also records the committee of shard 91 and its addresses, and follows it when it changes. | Test: [`a_directory_tells_where_a_shard_stands_as_its_committees_hand_it_on`](../crates/meta/tests/global/tenants.rs) |
| clients need only the directory's charter | Test: [`the_directory_s_charter_leads_to_shards_whose_committees_changed`](../crates/node/tests/console/tenants.rs) |
| The shared shards learn each other's committees from the directory too | Test: [`the_shards_of_a_directory_believe_each_other_as_it_tells`](../crates/meta/tests/global/tenants.rs) |
| correct it with `tenant 90 stand 91` before the shard holds a space | Test: [`a_steward_corrects_where_a_shard_stands_until_a_space_is_on_its_way`](../crates/meta/tests/global/tenants.rs) |
| Once it holds one, not even the steward can replace its committee. | Test: [`no_steward_puts_another_committee_under_spaces_that_are_there`](../crates/meta/tests/global/tenants.rs) |
| They then accept up to `<n>` connections from clients whose keys they do not know. | Test: [`so_many_are_taken_and_so_many_from_one_place`](../crates/net/src/bft/guests.rs) |
| Such a guest can read the directory, and open, read and write a space of its own, and nothing else. | Test: [`a_guest_reads_and_writes_what_is_its_own_alone`](../crates/node/tests/console/tenants.rs); Test: [`a_guest_reads_the_spaces_it_writes_to_alone`](../crates/replication/bft/src/replica/rules/shared.rs) |
| All guests together get at most 512 MiB of memory | Test: [`what_guests_hold_is_bounded_together`](../crates/net/src/bft/guests.rs) |
| and half of the cores | Test: [`guests_are_worked_for_on_half_of_the_cores`](../crates/net/src/bft/guests.rs) |
| One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB. | Test: [`so_many_are_taken_and_so_many_from_one_place`](../crates/net/src/bft/guests.rs); Test: [`those_of_one_network_are_from_one_place`](../crates/net/src/bft/guests.rs); Test: [`what_those_of_one_place_hold_is_bounded`](../crates/net/src/bft/guests.rs) |
| Only that key reads, writes and erases it. | Model: [`asOwnersAsked`](../specs/tenants/tenants.qnt); Test: [`only_its_owner_erases_a_space_and_once`](../crates/meta/src/space/tenants.rs); Test: [`whoever_opens_a_space_reads_and_writes_it_alone`](../crates/node/tests/console/tenants.rs) |
| `erase` deletes everything in it for good. | Model: [`gone`](../specs/tenants/tenants.qnt) |
| It counts as stored until the members delete it, and that deletion is free. | Test: [`a_value_that_expired_costs_its_space_nothing_more`](../crates/node/tests/console/tenants.rs) |
| A write costs one unit, and one more for each KiB. | Test: [`a_unit_is_a_command_and_each_whole_kib_of_it`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| Every space may use 100 units a second, and beyond that what is left of 1,000 units a second that all share. | Test: [`a_space_uses_what_the_page_says_unless_told_otherwise`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| the write is refused, and works again the next second | Test: [`a_space_past_its_share_writes_again_the_next_second`](../crates/meta/tests/global/tenants.rs) |
| one busy space does not hold up the others | Model: [`within`](../specs/tenants/tenants.qnt); Test: [`a_busy_space_leaves_another_its_share`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| A full space can still read and delete. | Test: [`a_full_space_writes_again_once_it_made_room`](../crates/meta/tests/global/tenants.rs); Test: [`a_full_space_only_removes_until_it_made_room`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| New spaces go to the shard that has the fewest, among those filled to less than 85%. | Test: [`a_space_opens_where_the_fewest_are`](../crates/meta/src/space/tenants.rs); Test: [`a_space_opens_on_no_shard_that_is_nearly_full`](../crates/meta/tests/global/tenants.rs) |
| When 80% of the shared units were used over a minute, the space that used the most of them moves to the shard with the most to spare | Test: [`a_shard_is_relieved_when_it_is_busy_and_that_helps`](../crates/meta/tests/global/tenants.rs); Test: [`the_busiest_space_of_a_busy_shard_moves_to_an_idle_one`](../crates/meta/tests/global/tenants.rs) |
| the smallest that brings the shard below 80%, if the other shard stays below 80% too | Test: [`a_shard_makes_room_from_nine_tenths_where_there_is_ample`](../crates/meta/tests/global/tenants.rs); Test: [`a_space_moves_off_a_shard_that_is_about_to_be_full`](../crates/meta/tests/global/tenants.rs); Test: [`the_least_that_makes_ample_room_moves`](../crates/meta/tests/global/tenants.rs) |
| by half at 95%, and to nothing at 100% | Test: [`who_holds_the_most_stops_first_where_little_room_is_left`](../crates/replication/bft/src/replica/rules/shared/meter.rs); Test: [`what_each_may_hold_shrinks_with_the_last_tenth`](../crates/replication/bft/src/replica/rules/shared/strain.rs) |
| Writes stop for the largest spaces first. | Test: [`who_holds_the_most_stops_first_where_little_room_is_left`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| A steward can move one at any time | Test: [`only_a_steward_moves_a_space_and_only_to_a_shared_shard`](../crates/meta/tests/global/tenants.rs) |
| Data, owner and usage stay the same, and clients find the new place without a change. | Model: [`found`](../specs/tenants/tenants.qnt); Model: [`kept`](../specs/tenants/tenants.qnt); Test: [`a_space_moves_with_all_it_holds_and_back`](../crates/meta/tests/global/tenants.rs); Test: [`a_steward_moves_a_space_and_its_owner_finds_it`](../crates/node/tests/console/tenants.rs) |
| The owner can go on writing. | Model: [`nothingLost`](../specs/leaving/leaving.qnt); Model: [`oneTakes`](../specs/leaving/leaving.qnt) |
| Only while the last changes are brought, usually for less than a second, the space can be read but not written. | Model: [`soon`](../specs/leaving/leaving.qnt) |
| No new space goes to shard 91 after that. | Test: [`a_shard_that_is_to_be_empty_takes_no_space_until_it_is_shared_again`](../crates/meta/tests/global/emptying.rs) |
| The directory's nodes move those that are there to the other shared shards, many at a time, but fill none of these to 80% or more. | Test: [`many_spaces_leave_at_a_time_as_far_as_there_is_room`](../crates/meta/tests/global/emptying.rs); Test: [`those_that_leave_are_spread_over_where_there_is_room`](../crates/meta/tests/global/emptying.rs); Test: [`a_node_moves_the_spaces_off_a_shard_that_is_to_be_empty`](../crates/node/tests/console/tenants.rs) |
| After that no other space can be opened on shard 93 or moved to it, and the nodes do not move this one away by themselves. | Model: [`alone`](../specs/tenants/tenants.qnt); Test: [`a_reserved_shard_that_is_full_keeps_its_space`](../crates/meta/tests/global/tenants.rs); Test: [`a_space_has_the_shard_reserved_for_it_to_itself`](../crates/meta/tests/global/tenants.rs) |
| Choose an id that no shard has. | Model: [`oneFirst`](../specs/founding/founding.qnt); Test: [`only_a_steward_asks_for_a_shard_beside_one_it_placed_and_under_a_free_id`](../crates/meta/tests/global/founding.rs) |
| a node agrees only if it was started with `--founding <n>`, and to at most `<n>` shards | Model: [`wished`](../specs/founding/founding.qnt); Test: [`a_node_founds_a_shard_for_a_space_and_brings_it_there`](../crates/node/tests/console/tenants.rs) |
| goes by itself within a minute or so after the space moved away or was erased | Test: [`whoever_asks_has_the_shard_of_a_space_that_was_erased_removed`](../crates/meta/tests/global/founding.rs); Test: [`a_node_deletes_the_shard_it_founded_for_a_space_that_is_erased`](../crates/node/tests/console/tenants.rs) |
| It has to hold no space by then | Model: [`emptyLast`](../specs/founding/founding.qnt); Test: [`a_steward_alone_removes_a_shard_that_all_share`](../crates/meta/tests/global/founding.rs) |
| No shard that was started `like` it may be left. | Test: [`a_shard_goes_after_those_that_were_founded_beside_it`](../crates/meta/tests/global/founding.rs) |
| is given up with the same command | Test: [`a_shard_that_is_only_asked_for_is_asked_for_no_longer`](../crates/meta/tests/global/founding.rs); Test: [`a_shard_that_never_ran_is_waited_for_no_longer_once_it_is_removed`](../crates/meta/tests/global/founding.rs) |
| The id of a removed shard cannot be used again. | Model: [`goneForGood`](../specs/founding/founding.qnt) |
| Only that principal can tell the shard what was paid. | Test: [`a_ledger_takes_what_was_paid_from_the_cashier_alone`](../crates/replication/bft/src/replica/rules/shared.rs) |
| telling it twice does not count twice | Model: [`credited`](../specs/tenants/tenants.qnt); Test: [`paying_as_much_again_pays_nothing`](../crates/replication/bft/src/replica/rules/shared/account.rs) |
| When what is left covers only `<days>` more of storing what is there, writes are refused. | Model: [`lasting`](../specs/tenants/tenants.qnt); Test: [`a_space_writes_for_what_was_paid_and_keeps_some`](../crates/replication/bft/src/replica/rules/shared/meter.rs) |
| A space that never paid cannot be written. | Test: [`a_space_that_is_not_paid_for_is_read_and_not_written`](../crates/node/tests/console/tenants.rs) |
| Each space counts as 2 KiB even when empty. | Test: [`a_space_that_is_not_paid_for_is_read_and_not_written`](../crates/node/tests/console/tenants.rs); Test: [`one_that_holds_nothing_owes_for_itself`](../crates/replication/bft/src/replica/rules/shared/arrears.rs) |
| A space that stopped paying stays, unless the line ends with one more number | Test: [`one_that_pays_nothing_for_what_it_holds_owes_nothing`](../crates/replication/bft/src/replica/rules/shared/arrears.rs) |
| that many days after the balance reached zero, the nodes delete it | Model: [`warned`](../specs/tenants/tenants.qnt); Test: [`a_node_erases_a_space_that_nobody_pays_for_by_itself`](../crates/node/tests/console/tenants.rs); Test: [`one_that_nobody_pays_for_owes_and_ends_when_it_did_for_long_enough`](../crates/replication/bft/src/replica/rules/shared/arrears.rs) |
| `balance` shows how long is left. | Test: [`a_balance_says_when_what_nobody_pays_for_is_erased`](../crates/node/src/client.rs) |
| Paying for what is stored stops the deletion, until it has begun. | Test: [`one_that_ended_takes_neither_pay_nor_writes`](../crates/replication/bft/src/replica/rules/shared/arrears.rs); Test: [`what_is_paid_in_time_is_a_new_start`](../crates/replication/bft/src/replica/rules/shared/arrears.rs) |
| only that principal opens spaces | Test: [`only_openers_open_where_there_are_some`](../crates/meta/src/space/tenants.rs); Test: [`where_openers_are_named_only_they_open_spaces`](../crates/node/tests/console/tenants.rs) |
| It can neither write nor erase it afterwards. | Test: [`a_space_opened_for_another_is_theirs`](../crates/meta/src/space/tenants.rs); Test: [`where_openers_are_named_only_they_open_spaces`](../crates/node/tests/console/tenants.rs) |
