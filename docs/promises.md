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

## [What an app keeps](app-data.md)

| Promise | Backed by |
| --- | --- |
| Everything a call writes applies together, or not at all when it fails. | Test: [`a_failed_procedure_writes_nothing`](../crates/procedures/wasm/src/tests.rs) |
| all lay it out in the same bytes | Test: [`TestTakesLieAsInEveryLanguage`](../crates/procedures/go/kept_test.go); Test: [`TestRecordsLieAsInEveryLanguage`](../crates/procedures/go/oleaphtest/records_test.go); Test: [`TestAScopeLiesAsInEveryLanguage`](../crates/procedures/go/scope_test.go); Test: [`TestMapsAreLaidOutAsInEveryLanguage`](../crates/procedures/go/scope_test.go); Test: [`takes_lie_as_the_js_sdk_lays_them_out`](../crates/procedures/guest/src/kept/limit/tests.rs); Test: [`a_scope_lies_as_the_js_sdk_lays_it_out`](../crates/procedures/guest/src/kept/scope/tests.rs); Test: [`a_procedure_reads_and_writes_a_typed_map_as_a_client_lays_it_out`](../crates/procedures/wasm/src/tests.rs) |
| A map is sorted by its keys, so it also gives its two ends and clears a part of itself | Test: [`a_map_does_what_a_sorted_map_does`](../crates/procedures/guest/src/testing/tests.rs); Test: [`a_map_gives_its_ends_and_removes_a_range`](../crates/procedures/wasm/src/tests.rs); Test: [`a_map_gives_its_ends_and_deletes_a_range`](../crates/procedures/wasm/tests/js.rs) |
| `getMany` and `putMany` do in one step what `get` and `put` would do once for each entry. | Test: [`many_entries_are_put_and_got_at_once`](../crates/procedures/wasm/tests/js.rs) |
| For a thousand entries they take about half the time | **Nothing yet.** It was measured by hand, and no benchmark that runs again does. |
| After that time the key holds nothing | Test: [`values_live_until_their_time_is_over`](../crates/procedures/guest/src/testing/tests.rs); Test: [`a_value_put_to_expire_lives_until_then`](../crates/procedures/wasm/src/tests.rs); Test: [`a_value_put_to_expire_lives_until_then`](../crates/procedures/wasm/tests/js.rs) |
| each post has a set of its own | Test: [`a_set_holds_each_thing_once_apart_for_each_key_and_place`](../crates/procedures/guest/src/testing/tests.rs); Test: [`a_set_holds_each_thing_once_and_apart_for_each_key`](../crates/procedures/wasm/src/tests.rs); Test: [`a_set_and_a_cell_are_apart_for_each_key`](../crates/procedures/wasm/tests/js.rs) |
| A number is never used again | Test: [`a_journal_numbers_what_it_is_given`](../crates/procedures/guest/src/kept/records/tests.rs) |
| It keeps every record, or the last `maxLength` (`max_len`), or each for `maxAge` milliseconds | Test: [`a_journal_keeps_as_many_as_it_is_told`](../crates/procedures/guest/src/kept/records/tests.rs); Test: [`a_journal_keeps_each_as_long_as_it_is_told`](../crates/procedures/guest/src/kept/records/tests.rs) |
| `appendMany` (`extend` in Rust, `Append` of them all in Go) is much faster than `append` for each. | **Nothing yet.** It was measured by hand, and no benchmark that runs again does. |
| Values leave in the order they came. | Test: [`a_queue_gives_back_in_order`](../crates/procedures/guest/src/kept/records/tests.rs) |
| It never lets more than `times` through in any stretch of `per` | Test: [`no_stretch_of_time_has_more`](../crates/procedures/guest/src/kept/limit/tests.rs) |
| A take that is refused writes nothing and counts for nothing. | Test: [`a_take_is_let_through_again_once_it_is_old_enough`](../crates/procedures/guest/src/kept/limit/tests.rs) |
| read and written at any byte | Test: [`what_is_written_is_read_across_pages`](../crates/procedures/guest/src/kept/volume/tests.rs); Test: [`a_volume_is_read_and_written_at_any_byte`](../crates/procedures/wasm/src/tests.rs); Test: [`a_volume_is_read_and_written_at_any_byte`](../crates/procedures/wasm/tests/js.rs) |
| A read or a write past the end fails | Test: [`nothing_is_read_or_written_out_of_bounds`](../crates/procedures/guest/src/kept/volume/tests.rs) |
| A page of zeros takes no space. | Test: [`a_page_keeps_no_zeros_it_ends_in`](../crates/procedures/guest/src/kept/volume/tests.rs) |
| Two types never share a key, whatever they are called. | Test: [`nothing_shares_a_key_with_another`](../crates/procedures/guest/src/kept/scope/tests.rs) |
| One migration changes the data of every room, and of every plot. | Test: [`each_part_of_a_structure_is_written_again_as_its_versions_say`](../crates/procedures/guest/src/kept/data/structure/tests.rs) |
| An app that uses the new type and does not say `upgrade` is refused | Test: [`a_structure_that_is_not_brought_to_its_version_is_refused`](../crates/procedures/guest/src/kept/data/structure/tests.rs) |
| it is never older than what the function would return now | Model: [`exact`](../specs/results/across.qnt); Model: [`exact`](../specs/results/results.qnt); Test: [`a_result_is_never_older_than_the_last_write_nor_torn`](../crates/access/client/live/src/tests/told/worked.rs); Test: [`what_an_app_keeps_goes_with_the_write_that_changes_it`](../crates/node/tests/console/apps/cached.rs) |
| it fails if it asks for the time, for who called or for something random. | Test: [`what_is_of_the_call_alone_is_no_result`](../crates/procedures/wasm/src/tests/results.rs) |
| Its clock stands still until the test moves it | Test: [`values_live_until_their_time_is_over`](../crates/procedures/guest/src/testing/tests.rs) |

## [Oleaph Apps](apps.md)

| Promise | Backed by |
| --- | --- |
| A call that writes runs on every replica alike, as part of applying the write. | Test: [`a_call_draws_the_same_for_whoever_runs_it_and_nothing_twice`](../crates/procedures/wasm/src/tests/edits.rs); Test: [`a_handlers_randomness_is_the_same_on_every_replica_and_new_for_each_moment`](../crates/procedures/wasm/src/tests/web.rs); Test: [`each_call_burns_the_same_fuel`](../crates/procedures/wasm/tests/js.rs) |
| Clients whose keys the console's `controllers <name> <key>…` lists can do the same from elsewhere, with `oleaph apps`. | Test: [`a_controller_installs_the_apps_of_a_cft_space_from_afar`](../crates/node/tests/console/apps.rs) |
| Every member of the committee compiles the new version ahead of time | Test: [`a_body_is_made_ready_before_it_is_put_together`](../crates/replication/bft/src/replica/rules/apps/bodies/tests.rs) |
| all switch at the same height | Proof: [`agreement`](../lean/Dag/Theorems.lean) |
| Apps built on the same engine, as all JavaScript apps are, share the parts that hold it: they are kept once | Test: [`apps_of_one_engine_share_its_parts_wherever_it_lies`](../crates/storage/src/command/install/parts/tests.rs) |
| only the parts that the space does not have yet are sent | Test: [`a_body_is_sent_in_the_parts_said_to_be_lacking`](../crates/meta/src/apps/bodies/tests.rs) |
| Where the version before has another part in the same place, the new one is packed over it | Test: [`a_version_goes_over_the_one_before`](../crates/meta/src/apps/bodies/tests.rs); Test: [`a_part_packs_over_the_one_it_replaces`](../crates/storage/src/command/install/parts/tests.rs) |
| It runs when a space installs the app for the first time, before the first call. | Test: [`a_setup_runs_once_before_any_call`](../crates/storage/src/command/kept/running/tests/setup.rs) |
| What differs from one space to another goes in a config, as JSON of up to 64 KiB. | Test: [`one_that_is_too_long_is_refused_and_does_not_decode`](../crates/storage/src/command/install/config.rs) |
| The setup runs once. A new version does not run it again, nor does the same app when it is uninstalled and installed again, as its data stays. | Test: [`a_setup_runs_once_before_any_call`](../crates/storage/src/command/kept/running/tests/setup.rs) |
| When it fails, the app is not installed, and nothing that it wrote is kept. | Test: [`an_app_whose_setup_fails_is_not_installed`](../crates/procedures/wasm/src/tests/setup.rs); Test: [`a_setup_that_fails_leaves_nothing`](../crates/storage/src/command/kept/running/tests/setup.rs) |
| is set up with the config of the app itself. | Test: [`a_stand_in_is_set_up_as_its_app_is`](../crates/meta/src/apps/publications/tests.rs); Test: [`it_is_set_up_with_the_config_of_the_app_itself`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests/stand_ins.rs) |
| In a `bft` space its job says why that failed, if it did. | Test: [`a_machine_puts_an_app_on_a_bft_space_whose_controller_approves`](../crates/node/tests/console/apps/deploying.rs) |
| While the version before may still run on a shard, the new one writes with `down`, so that both can read all that is there. | Test: [`the_format_waits_for_every_shard`](../crates/meta/src/apps/data/tests.rs) |
| A call that reads one of them before that gets it from `up`. | Test: [`an_app_reads_the_format_from_before_and_writes_its_newest`](../crates/procedures/wasm/tests/js.rs) |
| runs once for the space, on the shard that holds the app's first key | Test: [`a_change_does_nothing_where_the_first_key_of_the_app_is_not`](../crates/storage/src/command/kept/running/tests/rewriting.rs) |
| If the data is already in a format that the older version cannot read, the shards first rewrite it with `down`, and then change the version. | Test: [`after_it_the_last_version_runs_once_all_is_written_back`](../crates/meta/src/apps/data/tests.rs); Test: [`an_app_changes_its_data_while_it_runs_and_goes_back`](../crates/node/tests/console/apps/migrations.rs) |
| installing it is refused at first, with a reason that names the format the data would leave. | Test: [`a_version_without_a_way_back_writes_its_format_at_once`](../crates/meta/src/apps/data/tests.rs) |
| Install a version that handles the value, and it goes on. | Test: [`a_value_that_the_app_cannot_read_stops_it_until_another_version_runs`](../crates/storage/src/command/kept/running/tests/rewriting.rs) |
| A version that cannot read all the data is refused | Test: [`a_version_that_lacks_a_format_kept_here_is_not_taken`](../crates/storage/src/command/kept/running/tests/rewriting.rs) |
| A record of a journal or a queue keeps its number. | Test: [`records_stay_what_they_are_as_their_format_changes`](../crates/procedures/guest/src/kept/records/tests.rs) |
| The volume is to end within its first 16 MiB. | Test: [`a_volume_that_is_too_large_is_left_as_it_is`](../crates/procedures/guest/src/kept/volume/tests.rs); Test: [`a_volume_of_16_mib_is_written_again_by_one_call`](../crates/procedures/wasm/src/tests/rewriting.rs) |
| only then does the app change. Files that are there already are not sent again. | Test: [`files_go_first_and_then_the_app`](../crates/procedures/deploy/src/tests.rs) |
| next to a script or a style that replaces one of the last four versions, what changed since that one | Test: [`the_next_version_is_told_by_what_changed`](../crates/procedures/deploy/src/tests.rs) |
| The files of a version stay while the space keeps it, and for a day more. Then the next deploy removes them. | Test: [`the_files_of_a_version_stay_while_it_is_kept_and_a_day_more`](../crates/procedures/deploy/src/tests.rs) |
| Several deploys may go to one bucket at once. | Test: [`deploys_at_once_leave_each_other_their_files`](../crates/procedures/deploy/src/tests.rs) |
| Every file is checked against its name before anything is sent, and links are not followed. | Test: [`a_folder_that_no_build_left_is_refused`](../crates/procedures/deploy/src/tests.rs); Test: [`no_link_is_followed`](../crates/procedures/deploy/src/tests.rs) |
| show the version of a pull request, on data of its own | Test: [`a_pull_request_s_job_puts_an_app_of_its_own_and_removes_it`](../crates/host/publish/src/tests.rs) |
| put a version next to the live one, for a controller to make live | Model: [`approved`](../specs/publish/publish.qnt) |
| Uninstalling an app removes its publishers. | Test: [`an_app_that_is_uninstalled_loses_its_publishers`](../crates/meta/src/apps/publishers.rs) |
| The right is `pr`, `candidate` or `live`, as for a job but with no source | Test: [`a_machine_is_a_line`](../crates/crypto/jobs/src/publisher/text.rs); Test: [`a_machine_has_the_rights_it_was_given`](../crates/crypto/jobs/tests/machines.rs) |
| it signs a token for one version and its files, good for 10 minutes. | Test: [`a_machine_says_what_it_built_and_what_for`](../crates/crypto/jobs/tests/machines.rs) |
| It reads them from the checkout that it runs in, or takes them from `--repository <name>` and `--branch <name>`. | Test: [`a_machine_says_what_it_built_or_the_checkout_does`](../crates/node/src/args/project/keyed.rs) |
| A commit that fails is tried again at longer and longer intervals, up to an hour, and a newer one at once. | Test: [`what_fails_is_tried_again_less_and_less`](../crates/node/src/client/installing/following.rs) |
| The folder that it gets has the files of the commit only. | Test: [`a_branch_is_followed_wherever_git_is_spoken`](../crates/node/tests/console/apps/deploying.rs) |
| a commit is only put in place if one of the SSH keys in the file signed it, and it comes after the last one. | Test: [`only_those_listed_have_a_say_and_only_forward`](../crates/node/src/client/installing/following.rs) |
| A version that a controller went back from stays away until there is a new commit. | Test: [`a_branch_is_followed_wherever_git_is_spoken`](../crates/node/tests/console/apps/deploying.rs) |
| The app gets what the delegates of the repository agree that its default branch is at. | Test: [`what_a_radicle_node_tells_of_is_built_and_put_in_place`](../crates/node/tests/console/apps/deploying.rs) |
| such a push is built if the broker's filters let it, but not deployed. | Test: [`what_a_radicle_node_tells_of_is_built_and_put_in_place`](../crates/node/tests/console/apps/deploying.rs) |
| with a number that the first 13 digits of its id make | Test: [`a_patch_has_a_number_of_its_own`](../crates/node/src/client/installing/radicle.rs) |
| it is its principal in place of the service, and what it says of the repository, the branch and the commit | Test: [`a_machine_puts_an_app_with_a_key_of_its_own`](../crates/node/tests/console/apps/deploying.rs) |
| The last 100 are kept, until the app is uninstalled. | Test: [`the_newest_changes_of_an_app_stay`](../crates/meta/src/apps/history/tests.rs) |
| The shards of a `bft` space keep the last 32 themselves. | Test: [`the_newest_changes_are_told_until_the_app_goes`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests/chronicle.rs) |
| In a `bft` space, what a version did by itself says `committee` and what the members found: `onward` for the next step, `failing` when it failed too many people, and `elsewhere` when another shard had stopped it. | Test: [`a_version_goes_on_once_its_time_is_over_and_enough_members_say_so`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs); Test: [`a_version_that_enough_members_say_fails_goes_to_nobody`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs); Test: [`one_that_everybody_has_goes_back_only_for_what_another_shard_did`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| No file is written over, and a publisher that is there already is not added again. | Test: [`what_a_project_has_is_not_written_over`](../crates/node/src/client/installing/linking.rs); Test: [`a_linked_repository_deploys_with_no_more_said`](../crates/node/tests/console/doors/jobs.rs) |
| The app is removed 14 days after its last version if no job closes it. | Test: [`an_app_has_so_many_stand_ins_at_once_and_each_for_so_long`](../crates/meta/src/apps/publications/tests.rs) |
| An app has at most 10 of these at a time. | Test: [`an_app_has_so_many_stand_ins_at_once_and_each_for_so_long`](../crates/meta/src/apps/publications/tests.rs) |
| An app of your own gets such a name two days after the app for the pull request went, at the earliest. | Test: [`an_app_in_its_own_right_never_goes_with_a_pull_request`](../crates/meta/src/apps/publications/tests.rs) |
| In a `bft` space it gets it as soon as all that one kept is erased. | Test: [`none_comes_back_before_all_that_it_kept_went`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests/stand_ins.rs) |
| good for one version and its files | Model: [`once`](../specs/publish/publish.qnt); Test: [`a_job_puts_its_version_once`](../crates/meta/src/apps/publications/tests.rs) |
| A job is refused when the live version changed after the job looked, so a slow job does not undo a newer one or a rollback. | Model: [`meant`](../specs/publish/publish.qnt); Test: [`a_job_that_knew_of_fewer_changes_changes_nothing`](../crates/meta/src/apps/publications/tests.rs) |
| The node keeps a file only if it is what its name says | Test: [`the_entrance_takes_no_file_that_is_not_what_it_says`](../crates/host/publish/src/tests/files.rs) |
| reads the service's keys from the service | Test: [`a_key_counts_once_a_quorum_saw_it_lately`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests.rs) |
| its version waits until a controller makes it live, which signs for exactly that version. | Test: [`a_job_puts_a_candidate_that_a_controller_makes_live`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests.rs) |
| A quantum computer could forge the signature of such a service, so `live` is for | Test: [`a_shard_registers_only_whom_it_can_take_at_their_word`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests.rs) |
| Pull requests are shown as in a `cft` space. | Test: [`a_committee_shows_the_merge_requests_of_a_linked_repository`](../crates/node/tests/console/doors/jobs.rs) |
| lack `down` cannot, and is refused here. | Test: [`some_people_get_first_what_writes_the_format_of_the_others`](../crates/meta/src/apps/data/tests.rs) |
| The data goes on to the new format once everybody has the new version. | Test: [`a_change_waits_for_the_version_that_some_people_get`](../crates/meta/src/apps/data/tests.rs) |
| Once requests of 3 people do, the new version is taken back. | Test: [`one_that_fails_in_the_shadow_is_stopped_before_anybody_gets_it`](../crates/meta/src/apps/rollouts/tests.rs); Test: [`three_in_the_shadow_stop_one`](../crates/procedures/rollout/src/evidence.rs) |
| One request in 20 is tried, and at least one a second when there are fewer. | Test: [`some_requests_are_taken_to_be_tried_on`](../crates/storage/src/command/kept/shadow.rs) |
| Whoever has it keeps it at the next step | Model: [`steady`](../specs/rollout/rollout.qnt) |
| the next version starts with other people | Test: [`another_rollout_starts_with_other_people`](../crates/procedures/cohort/src/cohort.rs) |
| In a `bft` space it goes by what the signature covers: the header, which `@oleaph/signer` sets from the page's cookie, or else who signed it. | Test: [`where_only_the_caller_is_believed_a_signature_says_whom_a_call_is_of`](../crates/access/http/src/tests/rollout.rs); Test: [`a_call_is_of_whom_the_covered_header_names`](../crates/procedures/web/src/tests.rs) |
| Each is counted once, so a single broken device does not stop a version. | Test: [`each_is_counted_once_and_by_the_version_they_got`](../crates/procedures/cohort/src/failing.rs) |
| When only the new one fails, this takes 3 people at 5%, 6 at 25% and 12 at 50%. | Test: [`one_that_alone_fails_is_stopped_after_a_few`](../crates/procedures/rollout/src/evidence.rs) |
| Two versions that are alike are confused once in 1,000 rollouts at most. | Test: [`two_that_are_alike_are_hardly_ever_told_apart`](../crates/procedures/rollout/src/evidence.rs) |
| The version is held where it is, for you to decide. | Test: [`one_is_held_once_when_the_version_before_fails_too`](../crates/meta/src/apps/rollouts/tests.rs) |
| The version waits for it. | Test: [`it_goes_on_by_itself_once_its_time_is_over_and_every_shard_has_the_step`](../crates/meta/src/apps/rollouts/tests.rs) |
| A shard takes a step, or goes back, once `f + 1` of its members say so. | Model: [`grounded`](../specs/rollout/ledgers.qnt); Test: [`a_version_goes_on_once_its_time_is_over_and_enough_members_say_so`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs); Test: [`a_version_that_enough_members_say_fails_goes_to_nobody`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| No shard is more than one step ahead of another. | Model: [`careful`](../specs/rollout/ledgers.qnt); Test: [`it_goes_on_only_once_every_other_shard_is_as_far`](../crates/procedures/rollout/src/record.rs) |
| also those that gave the version to everybody already | Model: [`told`](../specs/rollout/ledgers.qnt); Test: [`one_that_everybody_has_goes_back_only_for_what_another_shard_did`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| also when `begin` puts another version on its way before this one is over | Test: [`a_later_one_elsewhere_tells_how_this_one_ended_there`](../crates/procedures/rollout/src/record.rs); Test: [`a_shard_goes_back_when_the_next_version_cut_this_one_short_elsewhere`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| All go back to the same version, however far each was. | Model: [`alike`](../specs/rollout/ledgers.qnt); Test: [`shards_go_back_to_the_same_version_after_the_next_one`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| a shard writes the new format only once every shard gave the version to everybody. | Model: [`lasting`](../specs/rollout/ledgers.qnt); Test: [`an_app_goes_on_to_the_format_of_a_version_once_every_shard_has_it`](../crates/replication/bft/src/replica/rules/apps/versions/rollouts/tests.rs) |
| `rollout` tells how far the hindmost shard is. | Test: [`a_version_is_as_far_as_the_shard_that_is_behind`](../crates/node/src/client/installing/committee.rs) |
| Of each app a space keeps the version that runs, the last three that ran before it, and the last three that were tried. | Test: [`those_it_ran_last_are_kept`](../crates/storage/src/command/install/editions.rs); Test: [`whatever_is_asked_keeps_few_and_none_twice`](../crates/storage/src/command/install/editions.rs) |
| One that does not run reads the app's real data and writes nothing | Test: [`a_version_beside_the_one_installed_answers_with_a_handler_that_only_reads`](../crates/storage/src/command/kept/running/tests/web.rs) |
| `GET`, `HEAD`, `OPTIONS` and `QUERY` are answered, any other method gets a `403`, and no WebSocket opens. | Test: [`a_version_tried_answers_at_an_origin_of_its_own_and_only_reads`](../crates/access/http/src/tests/hosted.rs); Test: [`a_version_tried_opens_no_websocket`](../crates/access/http/src/tests/hosted.rs) |
| what one app stores, and burns a day | Test: [`an_app_over_its_limits_is_curbed_until_its_day_is_over`](../crates/meta/src/apps/tests.rs); Test: [`a_curbed_app_runs_only_what_its_curb_lets_it`](../crates/procedures/wasm/src/tests.rs) |
| who writes the space: its apps alone, or `anyone` | Test: [`only_apps_write_a_guarded_shard_and_anyone_reads_it`](../crates/storage/src/command/kept/running/tests/apps.rs) |
| A call burns 1 of its fuel for each instruction it runs, 1 for each byte of the values it reads or writes | Test: [`a_call_burns_a_unit_for_each_byte_it_writes_or_reads`](../crates/procedures/wasm/src/tests/fuel.rs); Test: [`a_handler_burns_what_it_writes_too`](../crates/procedures/wasm/src/tests/fuel.rs) |
| One that burns more than it has stops, and none of its writes apply. | Test: [`a_call_stops_at_the_read_that_takes_it_past_its_fuel`](../crates/procedures/wasm/src/tests/fuel.rs) |
| How deep they are is counted, not left to the stack of the machine, so a call goes as deep on every node, whatever its processor. | Test: [`no_function_fills_the_stack_of_the_machine_before_it_is_counted_out`](../crates/procedures/wasm/src/components/depth/tests.rs) |
| One that goes too deep stops, as one out of fuel does. | Test: [`a_call_that_goes_too_deep_stops_and_writes_nothing`](../crates/procedures/wasm/src/tests/fuel.rs) |
| A `bft` shard burns at most 1 billion a height on calls that may write; the rest wait for the next height. | Test: [`a_call_across_shards_burns_its_height_s_fuel`](../crates/replication/bft/src/replica/rules/calls/tests.rs); Test: [`a_controller_lets_no_call_burn_more_than_a_height`](../crates/replication/bft/src/replica/rules/calls/tests.rs); Test: [`a_height_runs_calls_until_they_burned_its_fuel`](../crates/replication/bft/src/replica/rules/calls/tests.rs) |
| There `fuel` goes up to 1 billion, and the body of a request up to 3 MiB. | Test: [`a_controller_lets_no_call_burn_more_than_a_height`](../crates/replication/bft/src/replica/rules/calls/tests.rs); Test: [`a_controller_lets_no_request_be_larger_than_an_order_holds`](../crates/replication/bft/src/replica/rules/calls/tests.rs) |
| Each may ask `times` at once. | Test: [`as_many_go_at_once_as_in_all_of_the_time`](../crates/host/doors/src/budgets.rs) |
| A request beyond a limit is answered `429 Too Many Requests`, with `retry-after`, and the app does not run for it. | Test: [`a_caller_who_asks_too_often_is_turned_away_and_nobody_else`](../crates/access/http/src/tests/limited.rs) |
| A path that is written another way counts too,** such as `/Login/` or `/%6Cogin`, as some apps take these for `/login`. | Test: [`a_path_that_is_written_another_way_is_the_same`](../crates/procedures/rates/src/tests.rs) |
| Where nobody signed it, its address counts. | Test: [`a_caller_is_counted_wherever_from_and_an_address_where_nobody_signed`](../crates/access/http/src/asked/rates.rs) |
| A new version of the app that has the same limit goes on counting. | Test: [`a_limit_lasts_from_one_version_to_the_next`](../crates/access/http/src/asked/rates.rs) |
| One with a limit that makes no sense is not installed. | Test: [`limits_that_make_no_sense_are_said_to`](../crates/procedures/wasm/src/own.rs) |
| Each may ask while some of the fuel is left. | Test: [`whoever_burned_the_fuel_waits_and_nobody_else`](../crates/access/http/src/asked/rates.rs) |
| When none is left, the next message closes the connection with the code `1008`. | Test: [`a_websocket_ends_once_whoever_opened_it_has_no_fuel_left`](../crates/access/http/src/tests/limited.rs) |
| What it burns to draw one again counts for whoever asked when it was due. | Test: [`whoever_has_a_page_drawn_pays_for_it_and_nobody_who_sees_it`](../crates/access/http/src/pages/tests.rs) |
| Whoever asks for it is answered `503 Service Unavailable`, with `retry-after`, and the app does not run for it. | Test: [`nobody_may_ask_for_what_is_paused_until_then`](../crates/access/http/src/tests/limited.rs) |
| A pause ends by itself. | Test: [`one_ends_by_itself_and_of_two_about_the_same_the_last_counts`](../crates/storage/src/command/install/limits/pauses.rs) |
| What the app does by itself goes on:** its timers, what it called out for, and what other apps ask of it. | Test: [`what_is_paused_is_not_done_for_those_who_ask_until_then`](../crates/storage/src/command/kept/tests.rs) |
| With one more, the one that would end first ends. | Test: [`with_one_too_many_the_one_that_would_end_first_ends`](../crates/storage/src/command/install/limits/pauses.rs) |
| The app's history tells who paused it, and when | Test: [`a_pause_is_told_with_who_asked_for_it`](../crates/replication/bft/src/replica/rules/apps/versions/publishing/tests/chronicle.rs) |
| `key` is a prefix of the keys that the call may touch | Test: [`a_procedure_reaches_only_the_prefixes_it_declares`](../crates/procedures/wasm/src/tests.rs) |
| `422` when it fails, in which case nothing is written | Test: [`a_call_that_ended_well_or_failed_answers_its_reply`](../crates/access/http/src/answer.rs); Test: [`a_failed_procedure_writes_nothing`](../crates/procedures/wasm/src/tests.rs) |
| A call over prefixes on several shards runs as a transaction across them | Model: [`atomic`](../specs/ahead/ahead.qnt) |
| Before every answer the node checks that the data and the app are still the same, so a change shows on the next view. | Model: [`current`](../specs/live/once.qnt); Model: [`current`](../specs/pages/pages.qnt); Model: [`ofVersion`](../specs/pages/pages.qnt); Test: [`a_page_kept_is_served_until_what_it_shows_changes`](../crates/access/http/src/pages/tests.rs); Test: [`a_page_is_served_until_anything_it_read_changes`](../crates/access/http/src/pages/tests/watched.rs); Test: [`a_page_is_kept_until_what_it_read_changes`](../crates/node/tests/console/apps/live.rs) |
| in memory and in files that outlast a restart | Test: [`a_page_on_disk_outlasts_the_server`](../crates/access/http/src/pages/tests.rs) |
| sends the best one that the browser reads | Test: [`an_object_goes_in_the_smallest_form_the_browser_reads`](../crates/access/http/src/tests/objects.rs) |
| So a page that is open while a new version takes over still finds the scripts it loads later. | Test: [`a_version_that_ran_before_still_has_its_files`](../crates/access/http/src/tests/objects.rs) |
| with the values of the spans that it is in | Test: [`what_an_app_says_through_the_crate_tracing_is_logged_with_its_spans`](../crates/procedures/wasm/src/tests/logs.rs) |
| Saying something costs a call a unit of fuel for each byte. | Test: [`what_a_call_says_costs_it_fuel_for_each_byte`](../crates/procedures/wasm/src/tests/logs.rs) |
| `oleaph logs` asks every node, as a controller of the space | Test: [`a_controller_reads_what_an_app_logged_for_a_request`](../crates/node/tests/console/apps/logs.rs); Test: [`an_operator_reads_what_happened_to_the_node`](../crates/node/tests/console/apps/logs.rs) |
| `--follow` goes on with what comes. | Test: [`what_comes_later_is_shown_once`](../crates/node/src/client/watch/said.rs) |
| `--level warn`, `--text declined` and `--where user=5`, for lines in JSON, pick calls. | Test: [`lines_are_found_by_level_and_text`](../crates/disk/logs/src/query.rs); Test: [`lines_of_json_are_found_by_their_fields`](../crates/disk/logs/src/query.rs) |
| An answer over HTTP tells the number of its request in the header `oleaph-request` | Test: [`an_answer_tells_the_number_that_the_call_was_given`](../crates/access/http/src/tests/numbered.rs) |
| `--request <number>` shows what was logged for it. | Test: [`a_controller_reads_what_an_app_logged_for_a_request`](../crates/node/tests/console/apps/logs.rs) |
| in a `bft` space on every member: `on n1,n2,n3,n4` | Test: [`a_call_that_ran_on_several_nodes_is_shown_once`](../crates/node/src/client/watch/said.rs) |
| A node keeps the logs of an app for 7 days | Test: [`files_too_old_are_removed_as_it_opens`](../crates/disk/logs/src/writer.rs) |
| When less than 5% of the disk is free, the oldest go first. | Test: [`the_oldest_goes_when_the_disk_is_short_but_not_what_was_just_logged`](../crates/disk/logs/src/files.rs); Test: [`a_disk_lacks_what_is_missing_until_a_twentieth_is_free`](../crates/node/src/chores/balance/fare.rs) |
| A call that printed nothing and succeeded within a second leaves nothing. | Test: [`what_went_well_and_said_nothing_is_quiet`](../crates/disk/logs/src/entry.rs) |
| The query of a URL is never kept | Test: [`a_request_leaves_its_path_without_its_query`](../crates/storage/tests/logged.rs) |
| A call keeps its first and last 128 lines | Test: [`the_beginning_and_the_end_are_kept_of_many_lines`](../crates/disk/logs/src/lines.rs) |
| `oleaph logs` says how many | Test: [`what_was_not_kept_is_counted`](../crates/disk/logs/src/writer.rs) |
| A service is sent what is new at once. | Test: [`a_file_is_to_have_some_of_it_and_a_service_is_not`](../crates/node/src/client/watch/forwarding.rs); Test: [`a_collector_is_sent_what_comes_as_it_does`](../crates/node/tests/console/apps/logs.rs) |
| `<space>/<day>/<time>-<hash>.jsonl.gz` | Test: [`files_lie_in_the_folder_of_their_day`](../crates/node/src/client/watch/forwarding/sending.rs) |
| The number of the request is the id of the trace, `service.name` is the app and `service.namespace` the space. | Test: [`a_line_and_what_its_call_came_to_are_records_of_the_app`](../crates/host/telemetry/otlp/src/record.rs) |
| goes on from there when it starts again. | Test: [`a_controller_sends_what_a_space_logged_on`](../crates/node/tests/console/apps/logs.rs) |
| A record that a service calls malformed is left out, and it says so. | Test: [`a_call_that_is_refused_holds_up_no_other`](../crates/node/src/client/watch/forwarding/sending.rs) |
| Whoever visits sees a `500`; the reason is the operator's alone. | Test: [`an_operator_reads_why_an_app_failed_and_how_long_its_pages_took`](../crates/node/tests/console/apps.rs) |
| the app then sees who made it. Without one, the caller is nobody. | Test: [`a_signed_query_calls_as_its_signer_and_an_unsigned_call_as_no_one`](../crates/access/http/src/tests.rs) |
| Every member checks the signature and derives the call from the request, so the node in between can change neither the caller nor what was asked. | Test: [`a_call_is_whose_signed_request_it_carries_whoever_hands_it_over`](../crates/replication/bft/src/replica/rules/calls/tests.rs) |
| The app sees only the headers that the signature covers. | Test: [`a_handler_there_sees_the_headers_the_signature_covers_alone`](../crates/access/http/src/tests/proven.rs) |
| it is answered once `f + 1` members give the same answer at the same version | Test: [`a_committee_s_read_holds_once_f_plus_one_agree`](../crates/access/client/src/client/tests.rs); Test: [`a_committee_that_does_not_agree_is_not_believed`](../crates/access/client/src/client/tests.rs); Test: [`an_app_s_call_that_only_reads_is_answered_at_an_agreed_version`](../crates/access/client/src/direct/tests/queries.rs) |
| Each committee checks the values that are its own and runs the call again, so no node in between is trusted. | Model: [`genuine`](../specs/ahead/ahead.qnt); Test: [`a_shard_refuses_a_claim_its_keys_do_not_bear_out`](../crates/storage/src/command/kept/running/tests/ahead.rs) |
| A message to an app on another shard carries a proof that the sending committee sent it, and the receiving shard runs it once. | Model: [`atMostOnce`](../specs/letters/letters.qnt); Model: [`ranWasSent`](../specs/letters/letters.qnt); Test: [`a_message_runs_once_on_the_shard_of_its_keys_and_its_reply_is_handed_on`](../crates/replication/bft/src/replica/rules/apps/letters/tests.rs) |
| the node that is asked runs the call alone and passes on what it replied | Test: [`an_app_that_chose_so_is_read_on_the_node_that_was_asked_alone`](../crates/access/client/src/direct/tests/queries.rs) |
| what a node tells of is at most 20 seconds behind what the committee vouches for | Test: [`a_client_in_a_node_is_told_what_that_node_applied_while_its_word_counts`](../crates/access/client/src/client/tests.rs) |
| When the node cannot answer alone, the members agree after all. | Test: [`an_app_that_chose_so_is_read_on_the_node_that_was_asked_alone`](../crates/access/client/src/direct/tests/queries.rs) |
| A `cft` space has no such choice: the leader of a shard answers its reads alone. | Test: [`a_controller_installs_what_guards_no_machine`](../crates/meta/src/apps/controllers/tests.rs) |
| Every replica draws the same, no two calls do, and nobody knows a value ahead | Test: [`whatever_is_lost_each_height_has_one_value_and_no_two_the_same`](../crates/replication/bft/src/dag/member/tests/draws.rs) |
| the leader takes 32 bytes from its operating system for each call, and the log hands them to the other replicas. | Test: [`every_replica_gives_a_call_the_same_to_draw_from`](../crates/replication/raft/src/replica/cft/tests.rs) |
| No `f` members can know it earlier, or choose it. | Model: [`agreed`](../specs/beacon/beacon.qnt); Model: [`unforeseen`](../specs/beacon/beacon.qnt) |
| Whoever asked sees the value then, but cannot get another for the call, or stop it: if they do not go on, the members of that shard run it. | Model: [`kept`](../specs/ahead/ahead.qnt); Test: [`a_call_runs_with_the_value_it_was_given_and_no_other`](../crates/replication/bft/src/replica/rules/apps/handlers/tests/pledges.rs) |
| the node that asks for it draws the value, and tells the members with the call | Test: [`a_call_that_only_reads_across_shards_draws_what_its_client_chose`](../crates/access/client/src/direct/tests/ahead.rs) |
| A name that resolves to a private address is refused; to call one, list the address itself. | Test: [`only_places_named_are_called_and_a_name_may_not_lead_inside`](../crates/access/http/src/calls/outcall/tests.rs) |
| Each request carries an `Idempotency-Key`. | Test: [`an_outcall_brings_back_the_answer_and_names_itself`](../crates/access/http/src/calls/outcall/tests.rs) |
| Nothing that it writes applies before it is done. | Test: [`a_call_that_awaits_an_answer_writes_nothing_and_runs_again_with_it`](../crates/storage/src/command/kept/running/tests/awaiting.rs) |
| no other call writes a key that this one read or wrote, and none that may write reads a key that this one wrote | Test: [`of_two_that_want_seats_on_two_shards_one_pays`](../crates/access/client/src/direct/tests/ahead/paying.rs); Test: [`who_wants_what_one_pays_for_waits_until_it_is_written`](../crates/access/client/src/remote/tests/paying.rs); Test: [`a_timer_waits_for_who_pays`](../crates/node/tests/console/apps/paying.rs); Test: [`of_those_that_want_one_seat_one_pays`](../crates/replication/bft/src/replica/ledger/tests/finishing.rs) |
| So of all who want the same seat above, one pays. | Test: [`of_all_who_want_a_seat_only_one_pays`](../crates/node/tests/console/apps/paying.rs) |
| In a `cft` space it works only while the app answers an HTTP request. | Test: [`a_call_carries_answers_only_where_they_are_sent_for`](../crates/access/client/src/direct/tests/fetching.rs) |
| In a `bft` space a task, a message and the answer to another request can wait too, but only as long as the call keeps to the keys of one shard. | Test: [`what_gets_a_message_may_pay_and_so_may_what_hears_the_reply`](../crates/replication/bft/src/replica/ledger/tests/finishing.rs); Test: [`what_hears_of_a_timer_may_pay`](../crates/replication/bft/src/replica/ledger/tests/finishing.rs); Test: [`what_hears_of_an_answer_may_ask_more`](../crates/replication/bft/src/replica/ledger/tests/finishing.rs) |
| In a `bft` space the members of the committee send the request, each with the same `Idempotency-Key`, and the app gets the response that `f + 1` of them agree on | Test: [`of_all_who_want_a_seat_on_a_bft_space_only_one_pays`](../crates/node/tests/console/apps/paying.rs) |
| A call sends at most 16 requests, and waits at most 30 seconds in all. | Test: [`a_call_sends_no_more_requests_than_it_may`](../crates/access/client/src/direct/tests/fetching.rs); Test: [`a_request_waits_no_longer_than_its_call_may_take`](../crates/access/client/src/direct/tests/fetching.rs); Test: [`a_call_takes_no_longer_than_half_a_minute`](../crates/replication/bft/src/replica/ledger/tests/finishing.rs) |
| All runs of a call share the fuel of one. | Test: [`the_runs_of_a_call_share_its_fuel`](../crates/storage/src/command/kept/running/tests/awaiting.rs) |
| the app gets the response that `f + 1` of them agree on | Test: [`an_app_is_told_what_one_more_than_the_faults_say_alike`](../crates/replication/bft/src/replica/rules/apps/answers.rs) |
| or `Disagreed` after 30 seconds | Test: [`an_app_waits_for_the_silent_only_so_long`](../crates/replication/bft/src/replica/rules/apps/answers.rs) |
| Only the status, the body and `content-type` are compared | Test: [`a_plain_response_keeps_the_kind_of_its_body_and_no_other_header`](../crates/node/src/chores/outcall/shared.rs) |
| An app asks the models that its nodes reach at `http://models.internal/v1` | Test: [`an_app_asks_a_model_wherever_its_server_lies`](../crates/access/http/src/calls/outcall/tests.rs) |
| The node finds the server by the `model` in the body, and sends it its key in place of the app's. | Test: [`a_model_is_asked_at_its_server_with_the_key_of_the_node`](../crates/access/http/src/calls/outcall/models/tests.rs) |
| One server is asked once, by one node, and all replicas keep what the app makes of the answer. | Test: [`nobody_waits_for_who_asks_a_model`](../crates/node/tests/console/apps/paying.rs) |
| In a `bft` space the handler gets `Forbidden`. | Test: [`an_app_on_a_bft_space_asks_no_model_yet`](../crates/node/tests/console/apps/paying.rs) |
| Nothing else of the server is open to them. | Test: [`what_no_server_is_asked_is_answered_as_the_apis_do`](../crates/access/http/src/calls/outcall/models/tests.rs) |
| A call that asks a model waits at most 5 minutes in all, and nothing else waits for it meanwhile. | Test: [`a_call_that_asks_a_model_may_take_longer_until_others_wait_for_it`](../crates/access/client/src/direct/tests/fetching.rs); Test: [`nobody_waits_for_who_asks_a_model`](../crates/node/tests/console/apps/paying.rs) |
| once it has sent another server a `POST` it waits at most 30 seconds more. | Test: [`a_call_that_asks_a_model_may_take_longer_until_others_wait_for_it`](../crates/access/client/src/direct/tests/fetching.rs) |
| The program handles each request once, and the handler runs once, whatever machine dies meanwhile. | Model: [`once`](../specs/mailbox/mailbox.qnt); Test: [`another_leader_goes_on_wherever_one_stopped`](../crates/access/lenticel/tests/plot/courier.rs) |
| A request waits for four days, or as many milliseconds as `within` says, and then the handler gets `expired`. | Test: [`a_mail_no_daemon_answers_in_time_is_given_up`](../crates/access/lenticel/tests/plot/courier.rs) |
| A request may take 128 KiB with its headers, and a response 1 MiB. | **Nothing yet.** Only trials that are run by hand sent some of this size. |
| A shard keeps 10,000 unanswered requests, or 64 MiB of them. | Test: [`there_is_room_for_so_many_mails_and_bytes`](../crates/storage/src/command/kept/outbox.rs) |
| A call that would add more fails with `429` and writes nothing. | Test: [`a_call_that_asks_for_more_than_there_is_room_for_writes_nothing`](../crates/access/lenticel/tests/plot/courier.rs) |
| For any other the handler gets `refused`. | Test: [`a_mail_to_a_daemon_that_is_not_let_in_is_refused_at_once`](../crates/replication/bft/src/replica/rules/apps/errands/tests.rs) |
| It gets `unknown` when no machine that runs the daemon reported back, up to an hour after the time was over | Test: [`a_mail_that_nothing_is_brought_of_is_given_up_an_hour_after_its_moment`](../crates/replication/bft/src/replica/rules/apps/errands/tests.rs) |

## [Architecture](architecture.md)

| Promise | Backed by |
| --- | --- |
| The leader sends an entry while its own disk still writes it, and commits once a majority of the disks hold it. | Model: [`durability`](../specs/raft/raft.qnt); Test: [`the_leader_commits_with_two_follower_disks_before_its_own`](../crates/replication/cft/src/core/tests.rs); Test: [`the_leader_sends_before_its_disk_holds_the_entry`](../crates/replication/cft/src/core/tests.rs) |
| New nodes catch up as learners before they vote. | Test: [`a_new_node_votes_only_after_it_caught_up_and_then_counts_in_the_quorum`](../crates/checks/sim/tests/sim/layout/membership.rs) |
| a superquorum of the voters records a write as the leader appends it, and the client has its answer after one round trip | Test: [`a_write_a_superquorum_recorded_in_the_leaders_term_is_done_in_one_round`](../crates/access/client/src/direct/tests/fast.rs); Test: [`a_write_on_the_fast_path_takes_one_round_trip`](../crates/checks/sim/tests/sim/answering/fast.rs) |
| With `3f + 1` members, the shard stays correct even if `f` of them fail or lie. | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean); Test: [`a_lying_member_cannot_break_serializability`](../crates/checks/sim/tests/sim/byzantine.rs) |
| a client can check an answer against `f + 1` signatures | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt) |
| Vote keys change every epoch and the old ones are deleted. | Model: [`oneLine`](../specs/tenure/tenure.qnt) |
| a write signed for one cluster applies in no other | Test: [`a_signed_write_speaks_for_its_key_in_its_shard_alone`](../crates/access/client/src/signed.rs); Test: [`what_is_signed_for_one_cluster_applies_in_no_other`](../crates/replication/bft/src/replica/ledger/tests/replays.rs) |
| know each other by their public keys | Test: [`only_trusted_keys_get_through_and_only_as_themselves`](../crates/net/tests/quic.rs) |
| exchange keys with X25519MLKEM768 only | Test: [`a_classical_key_exchange_is_refused`](../crates/net/src/tls.rs); Test: [`replicas_agree_on_the_post_quantum_key_exchange`](../crates/net/src/tls.rs) |
| A node takes no key of a classical algorithm for another node or a client. | Test: [`a_classical_key_shakes_no_hands`](../crates/net/src/tls.rs) |
| every replica cuts the state at the same key, and the right half becomes a new shard with the same members | Test: [`both_halves_keep_their_keys_and_take_writes`](../crates/checks/sim/tests/sim/layout/splits.rs) |
| A node that missed the split opens an empty replica when it hears from the new shard, and gets its state from the leader. | Test: [`a_node_that_missed_the_split_comes_to_hold_both_halves`](../crates/checks/sim/tests/sim/layout/splits.rs) |
| A replica moves to another node by joining as a learner, catching up, voting, and only then replacing the old one. | Test: [`a_replica_moves_and_the_registry_follows`](../crates/checks/sim/tests/sim/layout/placement.rs) |
| it checks whether anything read was written since, and commits or aborts | Test: [`a_transaction_aborts_when_a_key_appears_in_a_range_it_scanned`](../crates/storage/src/state/tests.rs); Test: [`a_transaction_aborts_when_a_key_it_read_changed`](../crates/storage/src/state/tests.rs) |
| Every replica decides alike. | Model: [`stateMachineSafety`](../specs/raft/raft.qnt) |
| This is the moment the transaction commits. | Model: [`primaryDecides`](../specs/txn/txn.qnt) |
| If there is no decision yet, the primary aborts the transaction. | Test: [`whoever_runs_into_a_lock_past_its_deadline_resolves_it`](../crates/checks/sim/tests/sim/isolation/locks.rs) |
| It cannot make shards decide differently. | Model: [`atomic`](../specs/txn/txn.qnt) |
| Once all shards refuse, they delete the decisions from before that point. | Test: [`every_shard_is_fenced_before_any_forgets`](../crates/access/client/src/across/collect.rs); Test: [`decisions_long_past_their_deadline_are_forgotten`](../crates/checks/sim/tests/sim/isolation/locks.rs) |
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
| nodes put the program that they run into the archive as well | Test: [`a_node_notes_every_hour_which_program_it_runs`](../crates/node/src/chores/archive/program.rs) |
| Every release takes programs out, whichever put them there. | Test: [`a_program_comes_out_of_the_archive_that_another_release_wrote`](../crates/node/src/args/archival/program.rs) |
| A program that no node runs any more stays as long as the moments do. The last one always stays. | Test: [`a_program_goes_once_it_was_not_used_for_long_unless_none_was_later`](../crates/disk/program/src/tests.rs) |
| A restore starts a new space. | Test: [`a_bft_space_starts_again_as_a_new_one_as_of_a_moment`](../crates/node/tests/console/archive.rs) |
| It is checked against the old charter, so nobody has to trust another member. | Test: [`a_bft_space_starts_again_as_a_new_one_as_of_a_moment`](../crates/node/tests/console/archive.rs) |
| It should be the same for all. | Test: [`every_member_of_a_committee_goes_back_to_the_same_state`](../crates/node/tests/console/archive.rs) |
| Shards that [spaces share](shared-shards.md) are taken out one by one. | Test: [`shards_that_spaces_share_are_taken_back_to_a_moment_one_by_one`](../crates/node/tests/console/tenants.rs) |
| It works for any moment at which that shard already knew the other. | Test: [`shards_that_spaces_share_are_taken_back_to_a_moment_one_by_one`](../crates/node/tests/console/tenants.rs) |
| If the space had split and one member's archive does not cover all of it, pass the archives of several. | **Nothing yet.** A test starts a space that had split again from one archive that covers all of it, and none from the archives of several. |
| Clients need no change, and the owners of the spaces do nothing. | Test: [`a_client_goes_on_where_its_shard_is_gone`](../crates/access/client/src/client/tenant/tests.rs); Test: [`spaces_go_on_in_a_shard_that_was_restored_in_place_of_theirs`](../crates/node/tests/console/tenants.rs) |
| A space that was on shard 91 is as it was at the moment you chose. What was written later is lost. | Model: [`whole`](../specs/restoring/restoring.qnt); Test: [`a_space_stays_where_the_directory_leads_with_what_the_archive_held`](../crates/meta/tests/global/heirs.rs) |
| One that was opened later is there, but empty. | Test: [`a_space_opened_since_the_moment_is_opened_again`](../crates/meta/tests/global/heirs.rs) |
| One that had moved to shard 91 later is `lost`. Its owner can erase it and open it again. | Test: [`a_space_that_came_since_the_moment_is_lost_and_its_owner_erases_it`](../crates/meta/tests/global/heirs.rs) |
| One that had left is untouched, and its old copy on shard 93 is deleted. | Test: [`what_left_before_is_erased_where_the_shard_goes_on`](../crates/access/client/src/client/tenant/tests.rs); Test: [`spaces_go_on_in_a_shard_that_was_restored_in_place_of_theirs`](../crates/node/tests/console/tenants.rs) |
| A replacement cannot be taken back, and the id 91 cannot be used again. | Test: [`another_goes_on_only_as_the_operators_of_the_directory_said`](../crates/meta/tests/global/heirs.rs) |

## [Byzantine fault tolerant spaces](bft.md)

| Promise | Backed by |
| --- | --- |
| With `3f + 1` members, the data stays correct | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean) |
| available even if up to `f` of them stop, lie or sign two different things | Proof: [`commits_never_end`](../lean/Dag/Theorems.lean); Proof: [`every_slot_is_decided`](../lean/Dag/Theorems.lean) |
| The last word of a `member` line is the operator, who can have only one seat. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| The ids of the shard and of the space must be new to the meta shard | Test: [`a_chartered_space_takes_only_ids_never_handed_out`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| A node makes a new vote key for each epoch of each shard and deletes the last one, so that whoever breaks into it later cannot sign a false history in the name of an earlier committee. | Model: [`lasting`](../specs/tenure/tenure.qnt); Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_key_is_gone_once_its_epoch_is`](../crates/replication/bft/src/dag/member/keyring.rs) |
| A member that was away takes part again once a quorum of its committee has confirmed that it still decides. | Test: [`a_member_takes_the_blocks_it_was_sent_once_its_committee_says_it_stayed`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| If the committee changed meanwhile, the member follows it to the new one first. | Test: [`a_member_that_lags_takes_no_block_once_its_committee_went_on`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| A node that would keep its [archive](backup.md) longer than this does not start. | Test: [`a_node_archives_a_bft_shard_no_longer_than_its_charter_lets_it`](../crates/node/tests/console/archive.rs) |
| Once there is such a line, only the principals these lines name may write. | Test: [`only_a_writer_writes_and_a_forgery_leaves_no_trace`](../crates/replication/bft/src/replica/ledger/tests.rs) |
| where a node keeps its keys changes no hash and no proof. | Test: [`members_whose_nodes_allow_them_less_memory_go_on_as_the_others`](../crates/replication/bft/src/dag/member/tests.rs); Test: [`no_one_can_tell_where_a_ledger_keeps_its_keys`](../crates/replication/bft/src/replica/ledger/tests/filed.rs) |
| It starts from the first committee in the charter, and follows the changes that each committee signed over to the next. | Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_client_given_a_charter_follows_the_committee_on_when_it_no_longer_answers`](../crates/access/client/src/client/anchor.rs) |
| Without a charter, reads and writes of the space fail. | Test: [`a_charter_makes_a_bft_space_clients_are_routed_to`](../crates/node/tests/console.rs) |
| hands it to `f + 1` members, so that no single one can change it or make up the answer | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_member_cannot_lie_about_a_write`](../crates/access/client/src/client/tests/signed.rs) |
| When a member stops, the writes it held go to another | Test: [`a_member_that_answers_nothing_for_a_while_is_handed_writes_only_now_and_then`](../crates/access/client/src/client/tests/signed.rs) |
| It then hands the writes it is given to the others, and the page says `1` until it caught up. | Test: [`a_replica_is_behind_once_all_it_takes_in_waited_long_for_a_while`](../crates/net/src/bft/backlog.rs); Test: [`a_replica_that_hears_late_is_behind_until_it_hears_in_time`](../crates/replication/bft/src/dag/member/replica/tests.rs) |
| The node in between can change neither what is asked nor what is answered. | Test: [`a_letter_that_was_changed_is_not_opened`](../crates/access/client/letters/src/letter.rs); Test: [`a_node_in_between_changes_nothing_that_is_believed`](../crates/access/client/letters/src/mail/tests.rs) |
| lets go of the key it voted with, and takes the shard from the others again | Test: [`a_member_whose_disk_lost_something_votes_again_only_with_another_key`](../crates/replication/bft/src/dag/member/replica/tests/lost.rs) |
| It keeps no other shard and no other member from anything. | Test: [`a_ledger_whose_files_are_damaged_keeps_no_other_from_anything`](../crates/node/tests/console/ledger.rs) |
| The damaged files stay in the shard's directory under `damaged` until it votes again. | Test: [`what_a_disk_lost_stays_until_the_member_votes_again`](../crates/replication/bft/src/dag/member/replica/tests/lost.rs) |
| It votes again once the committee knows it by a new key | Test: [`a_member_whose_disk_lost_something_votes_again_only_with_another_key`](../crates/replication/bft/src/dag/member/replica/tests/lost.rs) |
| With more members without a vote than the faults it survives, a shard decides nothing. | Test: [`a_member_whose_disk_lost_something_votes_again_only_with_another_key`](../crates/replication/bft/src/dag/member/replica/tests/lost.rs) |
| No more members than the faults it survives may keep their old vote key. | Test: [`a_change_lets_no_more_seats_keep_their_key_than_may_be_faulty`](../crates/replication/bft/src/committee.rs) |
| A new member starts with the same charter and catches up from the others. | Model: [`helped`](../specs/settle/settle.qnt) |
| Shards that [believe this one](commands.md#committees) learn of the change by themselves. | Test: [`a_shard_without_a_registry_believes_whom_its_peers_committees_handed_them_to`](../crates/replication/bft/src/replica/listing.rs) |
| Once every member told that it knows the next one, `renew` prints `level raise` | Test: [`a_committee_whose_members_all_know_the_next_level_goes_on_to_it`](../crates/replication/bft/src/dag/member/replica/tests/renew/levels.rs) |
| a member whose release does not know the level stops, and goes on once its release does. | Test: [`a_member_that_does_not_know_the_level_stops_until_its_release_does`](../crates/replication/bft/src/dag/member/tests/levels.rs) |
| It never does a command otherwise than the others. | Model: [`alike`](../specs/levels/epochs.qnt) |
| `level lower` also holds the level, until `level resume` or `level raise`. | Test: [`a_level_that_went_back_stays_until_told`](../crates/codec/levels/src/heading.rs) |
| A node can go back to the release before once its disk holds the shard as it is since. | Test: [`a_member_goes_back_to_the_release_before_once_the_level_did`](../crates/replication/bft/src/dag/member/tests/levels.rs) |
| A new shard starts on level 1. | Test: [`a_charter_may_start_its_shard_on_a_later_level`](../crates/access/charter/src/lib.rs) |
| It checks each record it reads by one member's proof, or by `f + 1` members that agree. | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_lying_member_is_outvoted`](../crates/access/client/src/client/tests.rs); Test: [`one_member_s_proof_answers_a_read`](../crates/access/client/src/client/tests.rs) |
| A record with a serial replaces the last one only if its serial is higher. | Model: [`advancing`](../specs/registry/registry.qnt); Test: [`an_operator_says_where_its_node_listens`](../crates/meta/tests/global.rs) |
| Only recorded nodes can sit on a committee, one for each operator. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| A committee that does not meet it is not recorded, except when the same members only change their keys. | Model: [`required`](../specs/registry/registry.qnt); Test: [`a_committee_meets_what_the_registry_requires`](../crates/meta/tests/global.rs); Test: [`a_committee_keeps_its_seats_when_the_registry_requires_more_of_others`](../crates/meta/tests/global/renewing.rs) |
| They draw the successor from the standby nodes that meet the requirements | Test: [`a_standby_node_that_fits_replaces_a_member`](../crates/meta/tests/global.rs) |
| endorse the change, and carry it out once a quorum agrees | Model: [`consentedTo`](../specs/registry/registry.qnt) |
| It completes even if up to `f` members stop or lie, as long as the others can reach each other in time. | Proof: [`changes_complete`](../lean/Dag/Theorems.lean); Test: [`a_change_that_a_member_far_away_must_consent_to_completes`](../crates/replication/bft/src/dag/member/tests/change.rs) |
| the members renew their keys when the key period ends | Test: [`the_same_committee_goes_on_under_other_keys_once_its_term_is_over`](../crates/meta/tests/global/renewing.rs) |
| A member that lost its vote key gets its seat back through the key it posted to the registry. | Model: [`seatedOnce`](../specs/registry/registry.qnt); Test: [`a_member_that_lost_its_key_goes_on_under_the_one_it_pledged`](../crates/meta/tests/global/renewing.rs) |

## [The console in a browser](browser.md)

| Promise | Backed by |
| --- | --- |
| A link works once, within ten minutes. | Test: [`a_browser_signs_in_with_a_link_and_then_with_its_key`](../crates/host/console/src/tests.rs); Test: [`an_invitation_lasts_ten_minutes`](../crates/host/console/src/tests.rs) |
| all nodes that answer, the last first | Test: [`the_last_call_comes_first_with_all_that_is_known_of_it`](../crates/node/src/client/watch/paged.rs) |
| Each has the version that is live, those kept to try or to go back to, its [publishers](apps.md#let-a-ci-service-publish-an-app), and its history | Test: [`an_operator_links_a_repository_and_sees_what_it_deploys`](../crates/node/tests/console/browser.rs) |
| One that does not answer within three seconds | **Nothing yet.** No test has a node answer late. |
| is shown as "No response", with what it said last and when | Test: [`what_a_node_said_last_is_kept_once_it_is_silent`](../crates/node/src/shown/others.rs) |
| The page then shows the files to add to the repository. | Test: [`an_operator_links_a_repository_and_sees_what_it_deploys`](../crates/node/tests/console/browser.rs) |
| A private repository needs an access token that may read it. | Test: [`an_operator_links_a_repository_and_sees_what_it_deploys`](../crates/node/tests/console/browser.rs) |
| The app may only read a repository's metadata | Test: [`an_app_is_asked_for_that_only_reads_what_repositories_are`](../crates/procedures/link/src/github/tests.rs) |
| **Disconnect** removes the app from the node. | Test: [`an_app_is_kept_until_it_is_forgotten`](../crates/node/src/shown/github.rs) |
| Each node writes down its own, in `console/history` in its directory, and removes it after a day. | Test: [`a_day_is_kept_and_no_more`](../crates/host/console/src/history.rs) |
| Remove the file to shut the browser out at once. | Test: [`an_operator_whose_file_is_removed_is_none`](../crates/host/console/src/tests.rs) |
| An operator reads the state of the whole cluster and the logs of its apps | Test: [`an_operator_s_browser_reads_what_apps_logged`](../crates/node/tests/console/browser.rs) |
| An operator sees of a graph only what its space grants them, or everybody. | Test: [`an_operator_sees_of_a_graph_what_the_space_grants_them`](../crates/node/tests/console/browser.rs) |
| An operator can link a repository to any app | Test: [`an_operator_links_a_repository_and_nobody_else`](../crates/host/console/src/tests.rs) |
| An operator can move a new version of an app on to more people, or take it back. | Test: [`an_operator_steers_a_version_on_its_way`](../crates/host/console/src/tests.rs); Test: [`an_operator_steers_a_version_on_its_way`](../crates/node/tests/console/browser.rs) |
| The page therefore opens on any node that runs, even when the others are gone. | Test: [`a_console_opens_while_no_shard_has_a_leader`](../crates/node/tests/console/browser.rs) |
| Browsers sign only on `localhost` or over HTTPS. | Test: [`a_console_is_opened_where_a_browser_signs`](../crates/host/console/src/origin.rs) |

## [Follow what a space changes](changes.md)

| Promise | Backed by |
| --- | --- |
| **Nothing is missed**, though shards split, move or change their leaders. | Model: [`noneMissed`](../specs/changes/changes.qnt); Test: [`all_is_told_once_and_in_order`](../crates/access/client/trail/src/tests.rs) |
| **The lines are in the order of their moments, and a transaction is on one line**, whichever shards it wrote to. | Model: [`noneMissed`](../specs/changes/changes.qnt); Test: [`all_is_told_once_and_in_order`](../crates/access/client/trail/src/tests.rs) |
| **The first copy fits what follows.** It is read in parts while others go on writing. | Model: [`copyIsTrue`](../specs/changes/changes.qnt); Test: [`a_copy_made_while_others_change_the_space_comes_to_what_it_holds`](../crates/access/client/trail/src/trail/tests.rs) |
| The first line without it says that you have all that the space held at that moment. | Test: [`whoever_follows_a_space_has_all_it_holds_and_then_what_changes`](../crates/node/tests/console/doors/changes.rs) |
| One that lies can neither make a change up nor hide one. | Test: [`one_that_lies_neither_adds_nor_hides_a_change`](../crates/access/client/src/client/agree.rs); Test: [`a_member_that_lies_changes_nothing_of_what_a_committee_tells`](../crates/access/client/trail/src/trail/tests.rs) |
| start again with `--from` and that moment | Test: [`whoever_follows_a_space_has_all_it_holds_and_then_what_changes`](../crates/node/tests/console/doors/changes.rs) |
| If you were away for longer than that, `oleaph changes` says so and stops. | Test: [`what_the_leader_forgot_another_replica_tells`](../crates/access/client/trail/src/tests.rs) |
| A space keeps nothing until you say `changes <name> kept` | Test: [`whoever_follows_a_space_has_all_it_holds_and_then_what_changes`](../crates/node/tests/console/doors/changes.rs) |

## [Running a cluster](cluster.md)

| Promise | Backed by |
| --- | --- |
| `oleaph key` makes the secret, or reads the one that is there, and prints the public key | Test: [`key_prints_the_same_key_every_time`](../crates/node/tests/console.rs) |
| Nodes also split shards on their own, once they grow too large (`--split-above`) | Test: [`a_node_splits_a_shard_that_outgrows_its_ceiling`](../crates/node/tests/console/nodes.rs) |
| or too busy (`--split-busier`) | Test: [`a_shard_is_busy_enough_to_split_by_writes_or_by_reads`](../crates/node/src/args/tests.rs) |
| a shard without a leader for 3 seconds | Test: [`what_passes_by_itself_is_not_told_and_what_lasts_is_told_once`](../crates/node/src/shown/noticing.rs) |
| holds another state than its committee signed | Test: [`a_replica_that_goes_astray_is_told_of_at_once`](../crates/node/src/shown/noticing.rs) |
| a replica of a `cft` shard that stopped by itself | Test: [`a_replica_that_broke_is_told_of_at_once_with_what_broke_it`](../crates/node/src/shown/noticing.rs) |
| a `cft` shard no majority of whose replicas holds the same | Test: [`replicas_of_which_no_majority_agrees_are_told_of_at_once`](../crates/node/src/shown/noticing.rs) |
| a disk with less than 10% free (an error with less than 5%), a write to the disk that takes a second | Test: [`a_disk_that_fills_up_is_told_of_until_there_is_room_to_spare`](../crates/node/src/shown/noticing.rs) |
| a node that does not answer for 20 seconds, and a clock more than half a second apart from another node's. | Test: [`a_node_that_is_silent_or_whose_clock_goes_apart_is_told_of`](../crates/node/src/shown/noticing.rs) |
| Each is told once, and once more when it is over. | Test: [`what_passes_by_itself_is_not_told_and_what_lasts_is_told_once`](../crates/node/src/shown/noticing.rs) |
| A replica of a `cft` shard stops by itself when it cannot do what the others do | Test: [`a_machine_that_cannot_apply_an_entry_stops_the_replica_before_it`](../crates/replication/cft/src/node/tests.rs); Test: [`a_replica_whose_log_holds_what_it_cannot_read_says_what_broke_it`](../crates/replication/raft/src/replica/cft/tests.rs) |
| `cannot vote yet` until the node has caught up. | Test: [`a_new_node_votes_only_after_it_caught_up_and_then_counts_in_the_quorum`](../crates/checks/sim/tests/sim/layout/membership.rs) |
| Once three do, the node takes in `s0` alone, and shards move to it on their own. | Test: [`a_shard_moves_from_a_full_node_to_an_empty_one`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_fourth_node_takes_over_for_one_that_is_lost_and_one_that_is_drained`](../crates/node/tests/console/nodes.rs) |
| The other nodes take its replicas over first, so every shard keeps three replicas throughout. | Test: [`a_cluster_settles_with_every_shard_on_nodes_that_stay`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_fourth_node_takes_over_for_one_that_is_lost_and_one_that_is_drained`](../crates/node/tests/console/nodes.rs) |
| Of each shard that the node holds, enough other replicas keep up to go on without it. | Test: [`the_console_tells_which_node_may_stop_and_on_which_level_the_cluster_is`](../crates/node/tests/console/nodes.rs) |
| The shards that it names would wait for it, as one of their other replicas is down or behind. | Test: [`the_console_tells_which_node_may_stop_and_on_which_level_the_cluster_is`](../crates/node/tests/console/nodes.rs) |
| A day after the last node told that it knows the next level, the shards go to it. | Test: [`shards_go_to_the_next_level_once_every_node_knew_it_for_a_day_and_back`](../crates/node/src/chores/levels.rs) |
| After `level lower`, a node can go back to the release before once its disk holds the shards as they are since. | Test: [`a_cluster_goes_to_another_release_and_back_while_clients_write`](../crates/checks/sim/tests/sim/levels.rs) |
| A node whose release does not know the level of a shard stops its replica there, and goes on with it once its release does. | Test: [`a_node_of_the_release_before_waits_and_goes_on_once_it_runs_the_next`](../crates/checks/sim/tests/sim/levels.rs) |
| It never does a command otherwise than the others. | Model: [`alike`](../specs/levels/levels.qnt); Test: [`a_cluster_goes_to_another_release_and_back_while_clients_write`](../crates/checks/sim/tests/sim/levels.rs) |
| clients go on to it without waiting for the node. | Test: [`a_call_goes_on_from_a_silent_node_to_the_leader_another_names`](../crates/access/client/src/client/tests/kept.rs) |
| The replicas on it stop, and the others go on. | Test: [`a_replica_that_does_not_open_keeps_no_other_from_it_and_opens_once_it_can`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| The node tries them again after a second, then less and less often, up to every 30 seconds. | Test: [`a_replica_that_fails_again_and_again_is_opened_less_and_less_often`](../crates/replication/raft/src/replica/cft/ward.rs) |
| One that came to something else than most of the others stops, and takes what it lacks from them | Test: [`a_follower_that_went_astray_takes_its_state_from_the_others`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs); Test: [`a_leader_that_went_astray_takes_its_state_from_the_others`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| a node that leads no shard | Test: [`a_shard_goes_on_when_a_follower_goes`](../crates/checks/sim/tests/sim/answering/standstill.rs) |
| until another leads: in tests, mostly within 0.3 seconds | Test: [`a_shard_whose_leader_goes_answers_again_once_a_follower_would_wait_no_longer`](../crates/checks/sim/tests/sim/answering/standstill.rs) |
| none, however many | Proof: [`fast_never_lost`](../lean/Raft/Theorems.lean); Proof: [`never_lost`](../lean/Raft/Theorems.lean) |
| It stays so while nodes are added and removed. | Proof: [`fast_never_lost`](../lean/Raft/Theorems.lean); Proof: [`never_lost`](../lean/Raft/Theorems.lean) |
| the replica takes what it lacks from the other nodes. | Test: [`a_node_whose_disk_is_new_has_nobody_lose_what_was_written`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs); Test: [`a_replica_that_finds_a_page_damaged_as_it_runs_takes_its_state_from_the_others`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs); Test: [`a_replica_whose_state_does_not_read_takes_it_from_the_others`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| no write that `sync` or `fast` answered is lost as long as the disks of a majority hold what they held. | Proof: [`fast_never_lost`](../lean/Raft/Theorems.lean); Proof: [`never_lost`](../lean/Raft/Theorems.lean); Model: [`durability`](../specs/raft/raft.qnt); Test: [`random_runs_with_fast_writes_in_which_disks_lose_what_they_held_keep_what_is_done`](../crates/replication/cft/src/core/tests/fast.rs); Test: [`random_runs_in_which_disks_lose_what_they_held_lose_nothing_written`](../crates/replication/cft/src/core/tests/losing.rs); Test: [`a_node_whose_disk_is_new_has_nobody_lose_what_was_written`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs); Test: [`a_replica_whose_disk_lost_a_part_of_its_log_has_nobody_lose_what_was_written`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| A state that did not read, or that was not the others', is kept in `shards/<n>/damaged` until the replica is whole. | Test: [`a_replica_whose_state_does_not_read_takes_it_from_the_others`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| Once a majority runs again, the replica that holds the most leads. | Test: [`a_shard_that_lost_most_of_its_disks_goes_on_once_its_operator_gives_them_up`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| a replica that the others can still help refuses. | Test: [`a_shard_that_lost_most_of_its_disks_goes_on_once_its_operator_gives_them_up`](../crates/replication/raft/src/replica/cft/store/tests/mending.rs) |
| Once it has not answered for 30 minutes, the other nodes copy its shards from the replicas that are left. | Test: [`a_node_waits_half_an_hour_for_another_unless_told`](../crates/node/src/args/tests.rs); Test: [`a_lost_node_is_replaced_by_the_one_that_holds_the_least`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_node_is_lost_once_it_is_silent_for_long_or_drained`](../crates/node/src/chores/balance/homes/roll.rs); Test: [`a_fourth_node_takes_over_for_one_that_is_lost_and_one_that_is_drained`](../crates/node/tests/console/nodes.rs) |
| If the node comes back later, it drops the replicas it no longer owns | Test: [`a_fourth_node_takes_over_for_one_that_is_lost_and_one_that_is_drained`](../crates/node/tests/console/nodes.rs) |
| While more than a third do not answer, nothing is copied | Test: [`nothing_is_copied_while_more_than_a_third_are_silent_or_in_a_small_cluster`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| Replicas move from the fullest nodes to those with the most room. | Test: [`a_shard_moves_from_a_full_node_to_an_empty_one`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| No replica moves to a node whose disk is more than 80 % full | Test: [`a_reserve_is_a_part_of_the_disk`](../crates/node/src/args/upkeep.rs); Test: [`a_node_keeps_a_fifth_of_its_disk_free`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| If a shard needs a new replica and no node has room, `oleaph_shards_without_room` on the `--metrics` page of the node that leads `s0` is above zero | Test: [`a_shard_is_stuck_while_no_node_has_room_for_it`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_round_tells_its_pace_and_how_many_shards_are_stuck`](../crates/node/src/chores/balance/homes/tests.rs) |
| Replicas of a shard are spread over as many `--place`s as there are. | Test: [`a_cluster_settles_with_every_shard_on_nodes_that_stay`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`voters_stand_in_as_many_data_centers_as_they_can`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| In a cluster of more than 12 nodes, each shares shards with about ten others. | Test: [`a_node_is_crowded_by_an_eleventh_partner`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_node_of_a_large_cluster_shares_shards_with_few_others`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| Three of them vote, or five in a cluster of five nodes or more. | Test: [`the_meta_shard_keeps_three_or_five_voters_and_every_node`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| A replica is copied before the one it replaces goes, and both change places in one step, so a shard never counts on fewer votes than before. | Test: [`a_cluster_settles_with_every_shard_on_nodes_that_stay`](../crates/node/src/chores/balance/homes/plan/tests.rs); Test: [`a_lost_node_is_replaced_by_the_one_that_holds_the_least`](../crates/node/src/chores/balance/homes/plan/tests.rs) |
| Past the limit, the shard that takes the most memory keeps on disk alone the keys that were not used lately. | Test: [`the_one_that_holds_the_most_lets_some_go`](../crates/host/allowance/src/lib.rs) |
| or all together once there is room for all. | Test: [`keys_leave_memory_until_there_is_some_to_spare_and_come_back_once_all_fit`](../crates/node/src/chores/balance/space.rs) |
| When the graph of a shard takes the most, the parts of it that were not used lately stay on disk alone. | Test: [`the_largest_lets_go_until_there_is_room_to_spare`](../crates/host/allowance/src/lib.rs) |
| once the disks of most of its replicas are behind with that, its leader takes writes more slowly. | Test: [`a_leader_slows_down_while_a_quorum_is_behind`](../crates/replication/cft/src/node/tests/keeping.rs) |
| A shard that nobody writes to gives back what its log does not need | Test: [`a_log_at_rest_holds_no_more_than_its_records`](../crates/disk/wal/tests/recycle.rs) |
| The same key, such as `user/1`, is different data in another space. | Test: [`a_space_holds_its_own_keys_on_every_voter`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| A shard keeps working while a majority of them run | Test: [`another_replica_leads_once_the_leader_stops`](../crates/replication/cft/src/node/tests.rs) |
| the data stays correct even if fewer than a third of them fail or lie | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean) |
| A name is 1 to 63 lowercase letters, digits and `-`. It starts with a letter and does not end with `-`. | Test: [`names_follow_the_rule`](../crates/meta/src/space.rs) |
| A `cft` space syncs every write to the disks of a majority before it answers. | Proof: [`on_disk`](../lean/Raft/Theorems.lean); Model: [`durability`](../specs/raft/raft.qnt); Test: [`every_acknowledged_write_survives_a_full_cluster_restart`](../crates/checks/sim/tests/sim/simulation.rs); Test: [`random_faults_never_lose_an_acknowledged_write`](../crates/checks/sim/tests/sim/simulation.rs) |
| a power loss of a majority in between loses it | Test: [`logs_synced_every_so_often_lose_only_what_a_power_loss_caught`](../crates/checks/sim/tests/sim/simulation.rs) |
| the leader's log holds it | Model: [`earlyApplies`](../specs/early/early.qnt); Model: [`readsSeeEarly`](../specs/early/early.qnt); Test: [`a_client_answered_early_sees_what_it_wrote`](../crates/checks/sim/tests/sim/isolation/early.rs) |
| as safe as `sync` | Proof: [`fast_never_lost`](../lean/Raft/Theorems.lean); Model: [`doneStays`](../specs/curp/curp.qnt); Model: [`doneStays`](../specs/curp/replicas.qnt); Test: [`a_write_on_the_fast_path_that_was_done_stays`](../crates/checks/sim/tests/sim/answering/fast.rs) |
| a write that only sets or removes keys, which no other touched for a while, takes one round trip | Test: [`a_write_on_the_fast_path_takes_one_round_trip`](../crates/checks/sim/tests/sim/answering/fast.rs) |
| a power loss never leaves it applied in only some of them | Model: [`alike`](../specs/collect/collect.qnt); Test: [`a_power_loss_of_every_node_leaves_no_transfer_across_shards_by_half`](../crates/checks/sim/tests/sim/transactions.rs) |
| a power loss never leaves a message that ran though nobody sent it | Model: [`noneMadeUp`](../specs/messages/messages.qnt); Test: [`a_power_loss_of_every_node_leaves_no_message_heard_but_not_taken`](../crates/checks/sim/tests/sim/direct.rs) |
| an answer to one that did not run | Model: [`toldTruly`](../specs/messages/messages.qnt) |
| One transaction may span spaces of the same kind freely. | Test: [`spaces_alike_mix_freely`](../crates/access/client/src/across/tests.rs); Test: [`a_transaction_spans_spaces_alike_in_assurance`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| To span a `cft` and a `bft` space, an operator allows that pair first, with `mix <name> <name>`. | Test: [`assurances_mix_only_with_leave`](../crates/access/client/src/across/tests.rs); Test: [`pairs_given_leave_mix_and_name_spaces_there_are`](../crates/meta/src/registry.rs) |
| Such a transaction is decided on the `cft` side, so it is only as safe as that side | Test: [`a_mixed_transaction_is_decided_on_the_cft_side`](../crates/access/client/src/across/tests.rs) |
| A trusted client can read everything the node holds, but cannot take part in consensus. | Test: [`a_trusted_client_writes_and_reads_through_the_leader`](../crates/net/tests/quic.rs) |
| runs the operations it is given (`get <key>`, `put <key> <value>`, `del <key>`) as one transaction, across shards if need be | Test: [`a_trusted_client_runs_a_transaction_across_shards`](../crates/node/tests/console.rs) |
| `committed at <version>` means that the writes are final | Model: [`final`](../specs/txn/txn.qnt); Model: [`primaryDecides`](../specs/txn/txn.qnt) |
| What was decided about a transaction across shards is forgotten ten minutes after its deadline. | **Nothing yet.** Tests forget decisions some time after their deadline, and none checks that a node waits ten minutes. |

## [Copies outside the cluster](copies.md)

| Promise | Backed by |
| --- | --- |
| One such place and a key file are enough to get everything back after the cluster is gone. | Test: [`a_bucket_comes_back_from_its_copies_once_its_cluster_is_gone`](../crates/node/tests/console/objects/kept.rs); Test: [`a_bucket_comes_back_from_its_places_alone`](../crates/replication/keeper/src/tests.rs) |
| What one lost is filled in from the other. | Test: [`a_place_that_lost_a_bundle_gets_it_from_another`](../crates/replication/keeper/src/tests.rs) |
| `every` after a place has the keeper leave it alone until that many minutes passed. | Test: [`a_bucket_is_copied_no_more_often_than_a_place_is_to_have_it`](../crates/replication/keeper/src/tests.rs) |
| With every round the keeper reads some of each copy back and repairs what is missing or damaged. | Test: [`what_a_place_damaged_is_put_again`](../crates/replication/keeper/src/tests.rs); Test: [`what_all_places_damaged_is_copied_anew`](../crates/replication/keeper/src/tests.rs) |
| It reads a copy of up to 480 MiB in full every 30 days. | Test: [`a_period_reads_something_of_each_stretch`](../crates/replication/keeper/src/place/audit.rs); Test: [`frames_are_drawn_from_all_files`](../crates/replication/keeper/src/place/audit.rs) |
| If an object changes while the copy is made, the copy has either the old or the new version of it. | Model: [`current`](../specs/keeping/keeping.qnt) |
| Old copies stay | Model: [`lasting`](../specs/keeping/keeping.qnt) |
| Without any key the place is read only. | Test: [`without_a_key_files_are_only_read`](../crates/disk/filecoin/src/shelf/tests.rs) |
| When the deposit runs out within 60 days, the keeper says so every round. | Test: [`a_round_tells_of_a_place_that_is_not_paid_for`](../crates/node/src/client/keeping.rs); Test: [`an_operator_is_told_in_time_to_pay`](../crates/node/src/client/keeping.rs) |
| They are encrypted | Test: [`copies_open_with_their_key_alone`](../crates/replication/keeper/src/tests.rs) |
| Neither command opens the files, so neither needs the encryption key. | Test: [`a_copy_moves_to_another_place_with_all_its_moments`](../crates/replication/keeper/src/tests.rs); Test: [`all_that_lies_at_a_place_is_read_back`](../crates/replication/keeper/src/tests.rs) |
| Copy what b2 has to nas, earlier moments included. | Test: [`a_copy_moves_to_another_place_with_all_its_moments`](../crates/replication/keeper/src/tests.rs) |
| Remove what no moment of the last 90 days needs. | Model: [`whole`](../specs/keeping/keeping.qnt); Test: [`short_bundles_are_packed_anew_and_the_old_ones_go`](../crates/replication/keeper/src/tests.rs) |
| The last copy always stays, however old | Test: [`the_last_page_stays_however_old`](../crates/replication/keeper/src/tests.rs) |
| it first waits four hours for copies in progress to end | Test: [`files_are_removed_only_while_a_mark_keeps_others_off`](../crates/replication/keeper/src/place/visit.rs) |
| The keeper leaves that place alone meanwhile. | Test: [`nothing_is_put_where_files_are_being_removed`](../crates/replication/keeper/src/tests.rs) |
| Objects that exist are not overwritten; those that differ are listed. If it stops half way, run it again. | Test: [`bringing_back_again_ends_what_was_cut_short`](../crates/replication/keeper/src/tests.rs) |
| The keeper can copy the archive too: all keys, graphs and buckets of the cluster | Test: [`a_cluster_comes_back_from_copies_of_its_archive`](../crates/node/tests/console/lasting.rs); Test: [`an_archive_comes_back_from_its_places_alone`](../crates/replication/keeper/src/keeper/archiving/tests.rs) |
| What the last copy already has is not sent again. | Test: [`a_round_puts_what_changed_alone`](../crates/replication/keeper/src/tests.rs) |
| If the archive is too damaged for a complete copy, none is made | Test: [`a_file_that_is_gone_or_damaged_fails_the_copy`](../crates/replication/keeper/src/keeper/archiving/tests.rs) |
| `oleaph bring` fails if any file is missing. | Test: [`an_archive_comes_back_as_far_as_places_hold_it`](../crates/replication/keeper/src/keeper/archiving/tests.rs) |
| Members of a `bft` committee each copy their own archive | Test: [`a_bft_space_comes_back_from_copies_of_its_archive`](../crates/node/tests/console/lasting.rs) |

## [Oleaph Daemons](daemons.md)

| Promise | Backed by |
| --- | --- |
| one of them runs the program and the others wait | Test: [`a_lease_has_one_holder_at_a_time`](../crates/access/lenticel/tests/plot/main.rs) |
| When that machine dies, another continues from the same point within seconds. | **Nothing yet.** A trial that is run by hand measures how long it takes (crates/access/lenticel/trials/discord), and no test does. |
| another continues from the same point | Test: [`only_the_holder_of_the_lease_claims`](../crates/access/lenticel/tests/plot/main.rs) |
| What it writes while it handles one message is stored once, when it is done, so a counter does not count twice after a crash. | Test: [`a_turn_reaches_the_shard_as_it_ends`](../crates/access/lenticel/tests/plot/redis.rs); Test: [`a_turn_that_runs_again_gets_the_same_replies`](../crates/access/lenticel/tests/plot/redis.rs) |
| The address is `http://`, the app's name, then `.oleaph.internal`. | Test: [`an_app_is_at_a_host_of_its_own`](../crates/node/src/args/resident.rs) |
| The app sees which daemon called | Test: [`a_request_reaches_an_app_as_over_http`](../crates/access/lenticel/tests/plot/apps.rs); Test: [`a_hono_app_reads_who_called_and_the_calls_moment`](../crates/procedures/wasm/tests/js.rs) |
| The app does not run it a second time: the program gets the first reply. | Test: [`a_call_whose_reply_the_runner_took_with_it_runs_once`](../crates/access/lenticel/tests/plot/apps.rs); Test: [`a_daemon_s_call_runs_once_until_its_next_turn`](../crates/storage/src/command/kept/running/tests/apps.rs) |
| A call that only reads is not kept, and reads again. | Test: [`a_daemon_s_call_that_only_reads_or_is_of_no_turn_has_no_number`](../crates/storage/src/command/kept/running/tests/apps.rs) |
| The replies of the calls that write may take 16 MiB for one message. | Test: [`a_turn_has_its_bytes`](../crates/storage/src/command/outcall/heard.rs) |
| The app can [await an answer](apps.md#await-the-answer) of another server here too. | Test: [`an_app_that_a_daemon_calls_pays_too`](../crates/node/tests/console/apps/paying.rs) |
| Every machine that runs the daemon signs as the same one | Test: [`a_daemon_signs_as_the_same_one_forever`](../crates/access/lenticel/src/secret.rs) |
| Calls run once here too, and the app sees the daemon by its name. | Test: [`a_daemon_calls_once_where_its_principal_is_let_in`](../crates/replication/bft/src/replica/rules/calls/tests.rs) |
| Until the daemon is let in, the app's space refuses its calls. | Test: [`no_one_else_calls_as_a_daemon`](../crates/replication/bft/src/replica/rules/calls/tests.rs) |
| replaces the whole list, of 64 at most | Test: [`a_space_lets_in_so_many`](../crates/storage/src/command/install/parties/daemons.rs) |
| What the program stored with `--redis` and the calls it made to apps are not repeated, and the app gets one answer. | **Nothing yet.** The tests check this for chat messages, whose turns run as those of requests do, and a trial that is run by hand kills the machines during requests. |
| the app gets one answer | Test: [`a_mail_answered_unnoticed_is_forgotten_too`](../crates/access/lenticel/tests/plot/courier.rs) |
| Requests come one at a time, those of one shard in the order the app sent them. | Test: [`many_mails_come_in_order_and_while_answers_are_lost`](../crates/access/lenticel/tests/plot/courier.rs) |
| those of one shard in the order the app sent them | Model: [`inOrder`](../specs/mailbox/mailbox.qnt) |
| the app is told that the daemon gave up | Test: [`an_app_learns_whether_the_program_answered_or_was_given_up_on`](../crates/access/lenticel/tests/plot/courier.rs) |
| Any response of the program, also a `500`, is an answer. | Test: [`an_app_learns_whether_the_program_answered_or_was_given_up_on`](../crates/access/lenticel/tests/plot/courier.rs) |
| the same promises hold | Test: [`a_runner_goes_on_wherever_one_stopped`](../crates/access/lenticel/tests/plot/fetcher.rs) |
| No single node of the `bft` space is believed: a request counts only with its committee's proof. | Test: [`a_daemon_is_shown_what_the_apps_of_a_space_ask_of_it_and_answers`](../crates/access/client/src/client/tenant/tests/mails.rs); Test: [`mails_are_shown_by_one_member_whatever_another_says`](../crates/access/client/src/client/tests/mails.rs) |

## [HTTPS](https.md)

| Promise | Backed by |
| --- | --- |
| It speaks HTTP/2 and HTTP/1.1. | Test: [`a_request_is_told_alike_in_either_version_of_http`](../crates/host/edge/src/tests/clients.rs) |
| so replacing them needs no restart | Test: [`a_certificate_is_renewed_as_it_runs`](../crates/access/doors/postgres/src/serve/tests/guarded.rs); Test: [`a_certificate_of_no_use_is_told_once`](../crates/node/src/client/doors/certified.rs) |
| it sends everyone to the HTTPS origin (308) | Test: [`whoever_comes_without_tls_is_sent_to_the_edge`](../crates/host/edge/src/tests/clients.rs) |
| An app sees who asks in `x-forwarded-for` and `x-forwarded-proto`, as the node saw them. What a client writes there itself is dropped. | Test: [`a_request_says_whom_it_comes_from_as_the_server_saw_and_not_as_it_claims`](../crates/host/edge/src/tests.rs) |
| Each name gets a certificate of its own, when its first client comes | Test: [`a_name_gets_a_certificate_as_the_first_client_asks_for_it`](../crates/host/acme/src/tests.rs) |
| Nobody can have one made for a name that the node does not serve. | Test: [`a_server_is_there_for_its_base_and_the_origins_and_domains_of_its_apps`](../crates/access/http/src/tests/domains.rs); Test: [`a_node_has_certificates_made_for_the_names_it_serves`](../crates/node/tests/console/doors/edge.rs) |
| A certificate is renewed when the authority says, or once a third of its time is left. | Test: [`a_certificate_is_renewed_in_the_window_its_authority_says`](../crates/host/acme/src/term.rs); Test: [`a_certificate_is_renewed_once_a_third_of_its_time_is_left`](../crates/host/acme/src/term.rs) |
| the node asks it again in 5 minutes, and then after ever longer, up to an hour | Test: [`each_refusal_makes_the_next_turn_wait_longer`](../crates/host/acme/src/turn.rs) |
| One node has a certificate made, and all of them show it. | Test: [`servers_that_share_the_records_have_one_certificate_made`](../crates/host/acme/src/tests.rs); Test: [`nodes_that_a_name_leads_to_share_its_certificate`](../crates/node/tests/console/doors/edge.rs) |
| Whoever reads the space learns the names, but not the keys. | Test: [`nodes_that_a_name_leads_to_share_its_certificate`](../crates/node/tests/console/doors/edge.rs) |
| The nodes seal what is there by the first key as they read it | Test: [`what_nodes_share_is_sealed_by_a_new_key_as_a_node_starts`](../crates/node/tests/console/doors/edge.rs) |
| goes as the app made it | Test: [`what_is_to_go_as_it_is_does`](../crates/host/coding/src/taking.rs) |
| An answer goes uncompressed to a request with a cookie or an `authorization` header that another site has the browser make. | Test: [`what_another_site_may_have_a_user_ask_goes_as_it_is`](../crates/host/coding/src/taking.rs) |

## [Getting a node](install.md)

| Promise | Backed by |
| --- | --- |
| Nodes talk to each other only if the first two numbers of their versions are the same. | Test: [`releases_go_together_by_two_numbers_and_trials_only_with_themselves`](../crates/disk/release/src/lib.rs); Test: [`nodes_talk_as_both_their_releases_do`](../crates/net/src/connection/tests.rs) |
| Clients have a version of their own for what they say, and talk to every node that knows it, whatever the version of the node. | Test: [`a_client_is_told_that_a_node_is_of_another_release`](../crates/net/src/connection/tests.rs) |
| A trial version, such as `0.1.0-alpha.1`, talks only to the very same one. | Test: [`the_clients_of_a_trial_speak_as_no_others_do`](../crates/disk/release/src/speech.rs) |
| Otherwise a client fails with `incompatible-release`. | Test: [`what_joining_says_names_its_kind`](../crates/access/driver/src/failure.rs) |
| A node refuses a directory, a backup or an archive that another version wrote, unless the two go together in this way. | Test: [`a_node_refuses_the_data_of_another_release`](../crates/node/tests/console.rs); Test: [`a_backup_of_another_release_is_refused`](../crates/replication/raft/src/backup.rs); Test: [`an_archive_of_another_release_is_refused`](../crates/replication/raft/src/replica/cft/store/tests/archive.rs) |

## [Live answers](live.md)

| Promise | Backed by |
| --- | --- |
| **No change is missed.** | Model: [`noneMissed`](../specs/live/live.qnt); Test: [`a_listener_has_the_answers_as_of_the_moment_it_is_told_of`](../crates/checks/sim/tests/sim/live.rs) |
| The leaders of the shards that hold them tell the node of the first change to any of it, and the node makes the answer anew. | Test: [`a_change_is_told_once_until_it_is_heard`](../crates/shard/watches/src/watches/tests.rs) |
| All answers of a connection are of the same moment, as if they had been read at once. | Model: [`shownIsTrue`](../specs/live/live.qnt); Test: [`a_listener_has_the_answers_as_of_the_moment_it_is_told_of`](../crates/checks/sim/tests/sim/live.rs) |
| One that would be the same as before is not sent. | Test: [`what_a_client_follows_is_sent_again_whenever_it_is_another`](../crates/node/tests/console/apps/live.rs) |
| so a `REVOKE` takes effect on answers that are followed too | Test: [`what_a_client_follows_is_sent_again_whenever_it_is_another`](../crates/node/tests/console/apps/live.rs) |
| A client is told every few seconds that its answers still stand. | Test: [`a_change_is_told_soon_and_that_there_is_none_from_time_to_time`](../crates/access/client/live/src/tests/told.rs); Test: [`a_client_is_told_every_few_seconds_that_its_answers_stand`](../crates/node/tests/console/apps/live.rs) |
| A statement that writes is refused. | Test: [`a_statement_that_writes_is_not_followed`](../crates/node/tests/console/apps/live.rs) |
| **a member that lies cannot keep a change from you**, nor show you a value that nobody wrote | Model: [`heldStands`](../specs/live/committee.qnt); Test: [`no_member_that_lies_shows_in_an_answer`](../crates/checks/sim/tests/sim/live/lied.rs) |
| is asked last once it was alone with that three times in a minute | Test: [`who_alone_says_that_it_changed_three_times_is_asked_last`](../crates/access/client/live/src/ears/tests.rs) |
| the node that you are connected to tells of the changes alone | Test: [`a_node_that_is_believed_alone_tells_of_changes_alone`](../crates/access/client/src/client/tests/attending.rs) |
| A signed request goes to the members with its signature, so they do not take a node's word for who asks. | Test: [`a_space_that_believes_only_callers_is_given_what_they_signed`](../crates/access/http/src/socket/live/tests.rs) |
| A page of another origin may connect, but its cookies count for nothing, so another site cannot read what a person sees. | Test: [`a_page_of_another_origin_brings_nobody`](../crates/access/http/src/socket/live/tests.rs) |
| A [signed](apps.md#who-calls) request is followed for as long as its signature lasts | Test: [`a_signed_request_is_followed_until_its_signature_expires`](../crates/access/http/src/socket/live/tests.rs) |
| When an app answers with `cache-control: public`, one answer serves everyone who follows the same path on a node | Test: [`what_is_everybodys_is_asked_once_for_all_until_it_is_not`](../crates/access/http/src/socket/live/tests.rs) |
| \| answers that one connection follows \| 100 \| the next is refused \| | Test: [`a_client_follows_a_hundred_at_most`](../crates/access/http/src/socket/live/tests.rs) |
| \| the size of an answer \| 1 MiB \| `413` \| | Test: [`an_answer_that_is_too_long_says_so`](../crates/access/http/src/socket/live/tests.rs) |

## [PostgreSQL clients](postgresql.md)

| Promise | Backed by |
| --- | --- |
| a text that your key signed, for one database and for a time | Test: [`a_pass_is_changed_by_nobody_on_the_way`](../crates/access/doors/passes/src/pass/tests.rs); Test: [`a_pass_lets_its_signer_into_its_database_for_its_time`](../crates/access/doors/passes/src/pass/tests.rs) |
| Only post-quantum keys are taken. | Test: [`a_key_that_a_quantum_computer_breaks_lets_nobody_in`](../crates/access/doors/passes/src/pass/tests.rs) |
| What was not granted fails with `42501`. | Test: [`a_reader_changes_nothing`](../crates/access/doors/postgres/src/serve/tests/guarded.rs) |
| Hidden tables and columns are missing from `pg_catalog` too. | Test: [`the_system_tells_of_the_tables_that_one_may_see`](../crates/access/query/tests/queries/granted.rs) |
| Passes are taken over TLS or from the same machine only. | Test: [`a_pass_is_taken_over_what_is_encrypted`](../crates/access/doors/postgres/src/serve/tests/guarded.rs); Test: [`who_looks_after_a_database_learns_of_those_who_were_not_let_in`](../crates/access/doors/postgres/src/serve/tests/guarded.rs); Test: [`who_shows_nobody_is_told_nothing`](../crates/access/doors/postgres/src/serve/tests/guarded.rs) |
| so a renewed one needs no restart | Test: [`a_certificate_is_renewed_as_it_runs`](../crates/access/doors/postgres/src/serve/tests/guarded.rs) |
| One that lost to another fails with `40001` | Test: [`of_two_transactions_that_meet_one_is_refused`](../crates/access/doors/postgres/src/serve/tests.rs) |
| A `READ ONLY` transaction reads one moment, and does not fail because of other writes. | Test: [`a_transaction_that_only_reads_sees_one_moment`](../crates/access/doors/postgres/src/serve/tests.rs) |
| If permissions change while someone other than a writer has one open, it fails with `40001`. | Test: [`a_transaction_tells_of_no_time_when_one_saw_something_else`](../crates/access/doors/postgres/src/serve/tests/guarded.rs) |
| `CREATE TABLE`, `CREATE INDEX` and other declarations can be part of a transaction, and roll back with it. | Test: [`tables_are_declared_in_a_transaction_with_their_rows`](../crates/access/doors/postgres/src/serve/tests.rs) |
| `ALTER TABLE` takes several changes separated by commas, all or none. | Test: [`a_statement_makes_all_of_its_changes_or_none`](../crates/access/query/tests/queries/declared/altered.rs) |
| Such a column cannot be `UNIQUE`. | Test: [`an_index_has_no_place_for_a_document`](../crates/access/gql/tests/queries/declared.rs) |
| `SET TimeZone = 'Asia/Tokyo'` changes how a connection shows and reads `timestamptz`. | Test: [`moments_are_found_by_the_clocks_of_the_zone_that_is_set`](../crates/access/doors/postgres/src/serve/tests.rs); Test: [`moments_are_told_by_the_clocks_of_the_zone_that_is_set`](../crates/access/doors/postgres/src/serve/tests.rs) |
| `SET LOCAL` and `set_config(…, true)` last until the transaction ends | Test: [`what_a_transaction_sets_is_set_as_it_is_done`](../crates/access/doors/postgres/src/serve/tests.rs) |
| `SET` is undone with the transaction or the savepoint that is rolled back | Test: [`what_a_transaction_sets_is_set_as_it_is_done`](../crates/access/doors/postgres/src/serve/tests.rs) |
| `statement_timeout` stops a statement that runs longer with `57014` | Test: [`a_statement_runs_no_longer_than_is_set`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| nothing of it is changed | Test: [`a_change_that_is_stopped_is_made_whole_or_not_at_all`](../crates/access/query/tests/queries/declared/together/stopped.rs) |
| The time of a `COPY` includes that in which the client sends its rows. | Test: [`a_copy_runs_no_longer_than_is_set`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| `idle_session_timeout` ends a connection whose client asks for nothing | Test: [`a_client_that_is_silent_for_too_long_is_told_to_leave`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| `idle_in_transaction_session_timeout` one that leaves a transaction open | Test: [`a_client_that_is_silent_for_too_long_is_told_to_leave`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| `transaction_timeout` one whose transaction takes longer | Test: [`a_client_that_is_silent_for_too_long_is_told_to_leave`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| What the transaction did is undone, and the locks of the connection are free. | Test: [`a_client_that_is_silent_for_too_long_is_told_to_leave`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| hold across all nodes | Model: [`oneAtATime`](../specs/locks/locks.qnt); Test: [`a_lock_keeps_others_out_until_it_is_given_back`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| A connection whose node dies or is cut off loses its locks 20 seconds later at most. | Test: [`one_who_falls_silent_loses_its_locks_for_good`](../crates/access/doors/postgres/src/connection/locks/tests.rs) |
| a transaction that it began while it held a lock is not committed | Model: [`nonePast`](../specs/locks/locks.qnt); Test: [`what_began_with_a_lock_that_is_gone_is_not_done`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| `lock_timeout` bounds the wait. | Test: [`who_waits_too_long_is_told_so`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| one of them is told `40P01` | Test: [`of_those_who_wait_for_each_other_one_gives_up`](../crates/access/doors/postgres/src/serve/tests/locks.rs) |
| All rows that a `COPY` brings are added, or none. | Test: [`rows_come_in_as_lines_all_or_none`](../crates/access/doors/postgres/src/serve/tests/copying.rs) |
| The error for a bad row names its line and column. | Test: [`a_row_that_is_none_is_told_of_with_its_place`](../crates/access/doors/postgres/src/serve/tests/copying.rs) |
| `src` and `dst` of an edge table are given as the primary keys of the rows at the ends. | Test: [`edges_come_between_the_rows_that_they_name`](../crates/access/doors/postgres/src/serve/tests/copying.rs) |

## [Protect a node from crowds and attacks](protection.md)

| Promise | Backed by |
| --- | --- |
| An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of those connections: 32 at least and 1,024 at most. | Test: [`those_of_one_network_are_from_one_place`](../crates/host/doors/src/network.rs); Test: [`how_many_one_network_may_take_is_bounded_both_ways`](../crates/host/doors/src/room.rs); Test: [`those_from_one_network_leave_places_to_others`](../crates/host/doors/src/room.rs) |
| **A proxy on the same machine has no such limit,** nor has any other connection from there. | Test: [`those_from_this_machine_may_come_from_anywhere`](../crates/host/doors/src/room.rs) |
| **Every port keeps some connections for its own clients**, 64 at most | Test: [`a_crowd_at_one_door_leaves_places_at_another`](../crates/host/doors/src/room.rs); Test: [`a_large_room_keeps_no_more_than_enough_for_a_door`](../crates/host/doors/src/room.rs) |
| **Clients that stand still are let go.** | Test: [`a_client_that_sends_half_a_request_is_let_go_and_a_quiet_one_is_not`](../crates/access/doors/resp/src/serve/tests.rs); Test: [`a_guest_that_takes_nothing_of_what_it_is_sent_is_given_up`](../crates/host/doors/src/tests.rs); Test: [`a_client_without_tls_that_never_ends_what_it_asks_is_let_go`](../crates/host/edge/src/tests/clients.rs) |
| What clients send is in memory until it is answered. | Test: [`a_client_that_sends_more_than_there_is_room_for_is_told_and_left`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| **Who holds much leaves as much again.** Those from one address or network hold at most half of what is left | Test: [`those_from_one_network_leave_more_than_this_machine`](../crates/host/doors/src/load.rs); Test: [`whoever_holds_much_leaves_as_much_again`](../crates/host/shares/src/lib.rs) |
| Those from the same machine as the node, as behind a proxy, together hold at most half of it all. | Test: [`those_from_one_network_leave_more_than_this_machine`](../crates/host/doors/src/load.rs) |
| **A request that finds no room is refused**, with `503` over HTTP and `OOM` over Redis | Test: [`a_client_that_sends_too_much_unanswered_is_refused`](../crates/access/doors/resp/src/serve/tests.rs); Test: [`a_body_is_held_until_its_load_is_dropped`](../crates/host/edge/src/arriving.rs) |
| A PostgreSQL client whose message finds none is told `53200` and loses its connection. | Test: [`a_client_that_sends_more_than_there_is_room_for_is_told_and_left`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| **Replies count until they are sent.** Commands sent together that read more than there is room for are answered a few at a time. | Test: [`many_large_replies_are_sent_a_few_at_a_time`](../crates/access/doors/resp/src/serve/tests/crowded.rs) |
| One command that reads more than there is room for is refused with `OOM` | Test: [`a_command_that_reads_too_much_is_refused_and_the_next_is_not`](../crates/access/doors/resp/src/serve/tests/crowded.rs) |
| A statement of PostgreSQL that finds more rows than there is room for fails with `53200`, unless it has changed something for good. | Test: [`a_change_that_is_made_is_told_of_however_little_room_there_is`](../crates/access/doors/postgres/src/serve/tests/crowded.rs); Test: [`a_client_has_as_many_rows_waiting_as_there_is_room_for`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| **So does what a connection keeps between its requests** | Test: [`a_client_keeps_as_many_statements_as_there_is_room_for`](../crates/access/doors/postgres/src/serve/tests/crowded.rs); Test: [`what_temporary_tables_hold_finds_room_or_is_not_added`](../crates/access/doors/postgres/src/serve/tests/crowded.rs); Test: [`what_a_connection_keeps_counts`](../crates/access/doors/resp/src/serve/tests/crowded.rs) |
| **What a query holds while it runs counts too**: its rows, what it read, and what its transaction changed so far. | Test: [`what_a_query_holds_while_it_runs_finds_room_or_it_fails`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| One query holds at most 512 MiB, and so does one transaction. | Test: [`one_takes_half_a_gibibyte_at_most`](../crates/host/shares/src/room.rs) |
| The edges that a query goes along count as well, and it reads at most 256 MiB of them at a time. | Test: [`edges_that_are_read_count`](../crates/access/gql/tests/queries/graph/crowded.rs); Test: [`no_more_edges_are_read_at_once_than_there_is_memory_for`](../crates/disk/graph/src/partitions/reads.rs) |
| One that finds no room fails with `53200` over PostgreSQL and `503` over HTTP, and the others go on. | Test: [`what_a_query_holds_while_it_runs_finds_room_or_it_fails`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| What a node works out for the queries of other nodes has 512 MiB of its own, and one space takes at most half of it. | Test: [`one_space_takes_half_of_what_there_is_for_all_of_them`](../crates/access/client/src/remote/answering/as_of.rs) |
| What a query reads next comes to 64 MiB at most, unless one row alone is larger. | Test: [`large_rows_are_read_a_few_at_a_time`](../crates/access/gql/tests/queries/graph/less.rs) |
| What there is room for goes on at once, and the rest after it. | Test: [`large_rows_are_gone_through_with_as_many_at_once_as_there_is_room_for`](../crates/access/query/tests/queries/indexes.rs) |
| A shard keeps the newest of each slot, up to 1 MiB. | Test: [`a_slot_keeps_its_newest_bodies`](../crates/storage/src/command/kept/running/tests.rs) |
| A query that only reads stops when the client that asked closes its connection, on every node that reads for it. One that changes something goes on. | Test: [`what_only_reads_is_run_no_further_once_nobody_waits_for_it`](../crates/access/query/tests/queries/edits/led.rs) |
| **To read a query takes memory as well**: 512 bytes for each word and sign, and 12 KiB more for each query within it. | Test: [`a_statement_that_there_is_no_room_to_read_is_refused`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| One that finds no room for that is refused in the same way, before it is read. | Test: [`a_statement_that_there_is_no_room_to_read_is_refused`](../crates/access/doors/postgres/src/serve/tests/crowded.rs) |
| One in SQL has at most 1,664 columns, and joins at most 256 tables. | Test: [`a_short_text_is_no_long_work`](../crates/access/query/tests/queries/statements.rs) |
| One in GQL has at most 256 path patterns and `FOR` statements, at most 1,024 other statements, edge patterns and `LET` bindings, and at most 1,664 columns in a result. | Test: [`a_query_of_many_parts_is_refused_before_it_is_planned`](../crates/access/query/tests/queries/statements.rs) |
| What one `INSERT` adds does not count. | Test: [`a_query_of_many_parts_is_refused_before_it_is_planned`](../crates/access/query/tests/queries/statements.rs) |
| One whose queries within each other make more work than its length allows is refused with `54001` over PostgreSQL. | Test: [`a_short_text_is_no_long_work`](../crates/access/query/tests/queries/statements.rs) |
| `EXPLAIN` tells of a query of at most 2,048 steps. | Test: [`a_query_of_many_parts_is_refused_before_it_is_planned`](../crates/access/query/tests/queries/statements.rs) |
| It may stop for 60 seconds, and what comes buys time at the pace of 4 KiB a second. | Test: [`only_what_keeps_coming_is_waited_for`](../crates/host/doors/src/load.rs); Test: [`a_guest_that_stops_amid_something_is_let_go`](../crates/host/doors/src/tests.rs) |
| Between requests a Redis or PostgreSQL client may say nothing for as long as it likes. | Test: [`a_guest_that_stops_amid_something_is_let_go`](../crates/host/doors/src/tests.rs) |
| **What the head of an HTTP request shows to be in vain is refused without its body** | Test: [`a_body_that_would_be_read_in_vain_is_not_waited_for`](../crates/access/http/src/tests.rs) |
| **A client that is refused while it is still sending** may go on for up to 30 seconds, of which the node keeps nothing, so that it gets to read the answer. | Test: [`a_visitor_that_goes_on_and_on_is_let_go`](../crates/host/doors/src/tests.rs); Test: [`a_client_still_sending_hears_that_it_is_refused`](../crates/host/edge/src/tests/clients.rs) |
| **Who holds much leaves as much again.** Those who write to one space hold at most as much as they leave to others | Test: [`one_may_hold_as_much_as_it_leaves`](../crates/host/shares/src/lib.rs); Test: [`a_replica_takes_no_more_in_than_it_has_room_for`](../crates/replication/bft/src/dag/member/replica/tests/crowded.rs) |
| What the committee decides about itself has a part of its own. | Test: [`a_replica_takes_no_more_in_than_it_has_room_for`](../crates/replication/bft/src/dag/member/replica/tests/crowded.rs) |
| **A write that finds no room is refused at once.** | Test: [`a_replica_takes_no_more_in_than_it_has_room_for`](../crates/replication/bft/src/dag/member/replica/tests/crowded.rs) |
| **A write that expired as it waited is dropped**, and takes no room in a block. | Test: [`a_command_that_expired_as_it_waited_goes_with_no_block`](../crates/replication/bft/src/dag/member/replica/tests/crowded.rs); Test: [`what_waited_for_too_long_goes_with_no_block`](../crates/replication/bft/src/vertex/lanes.rs) |
| **Apps take turns.** However many wait at one app, a call of another comes next as soon as there is room. | Test: [`a_crowd_at_one_does_not_keep_another_waiting`](../crates/host/turns/src/line/tests.rs) |
| **So do those who ask one app, by where they come from** | Test: [`a_crowd_from_one_place_does_not_keep_those_from_others_waiting`](../crates/host/turns/src/line/tests.rs) |
| **What counts is how long the calls took, not how many they were.** | Test: [`turns_are_shared_by_how_long_they_took`](../crates/host/turns/src/line/tests.rs) |
| **Whoever has much under way leaves room to others.** The calls of one app take two thirds of the room at most, and those of them that come from one address or network three fifths. | Test: [`whoever_has_much_under_way_leaves_room`](../crates/host/turns/src/line/tests.rs) |
| **What is being written has a quarter of the room to itself.** | Test: [`calls_that_only_their_callers_wait_for_leave_room_for_a_shard_s`](../crates/procedures/wasm/src/slots.rs) |
| A node shakes hands with 1,024 of them at once, before it knows whether it trusts their keys. | Test: [`those_of_one_place_leave_room_to_shake_hands_to_others`](../crates/net/src/endpoint/knocks.rs) |
| **Who has many under way leaves twice as much to others**: those from one address or network have a third of them at most. | Test: [`those_of_one_place_leave_room_to_shake_hands_to_others`](../crates/net/src/endpoint/knocks.rs) |
| **While 64 or more shake hands, each has to show first that it is at the address it says** | Test: [`one_shows_that_it_is_there_first_while_many_who_did_not_shake_hands`](../crates/net/src/endpoint/knocks.rs) |
| **A handshake has 10 seconds.** | Test: [`one_that_goes_on_with_nothing_is_not_waited_for`](../crates/net/src/endpoint/knocks.rs) |
| **Requests: 100 a second, and 3,000 at once after a rest.** | Test: [`a_pace_says_how_often`](../crates/host/doors/src/senders.rs) |
| That is over HTTP and HTTPS, to S3, search and the console, and those of [guests](shared-shards.md). | Test: [`each_request_goes_on_record_and_says_whom_it_comes_from`](../crates/host/edge/src/tests/clients.rs) |
| **Failures to prove who they are: 1 a second, and 60 at once after a rest.** | Test: [`a_pace_says_how_often`](../crates/host/doors/src/senders.rs) |
| A signature that is wrong or has expired is one | Test: [`that_a_signature_does_not_hold_goes_on_record`](../crates/access/http/src/tests.rs) |
| and so is a key, a token or a password that does not hold | Test: [`who_shows_nobody_is_told_nothing`](../crates/access/doors/postgres/src/serve/tests/guarded.rs); Test: [`nobody_is_answered_without_a_key_that_holds`](../crates/access/doors/search/src/tests/keys.rs); Test: [`a_fault_of_who_asks_is_told_from_one_of_what_it_asks`](../crates/access/objects/src/s3/tests.rs) |
| as a node or client connects over QUIC | Test: [`that_a_key_is_not_trusted_goes_on_record`](../crates/net/src/endpoint/knocks.rs) |
| `senders` in the node's console lists who did, how many times and when. | Test: [`those_who_do_too_much_are_listed`](../crates/node/src/console/senders.rs) |
| The node counts for 16,384 senders at once, and remembers the last 256 who did too much, until it stops. | Test: [`a_crowd_takes_no_more_room`](../crates/host/doors/src/budgets.rs); Test: [`whoever_went_beyond_longest_ago_is_forgotten_first`](../crates/host/doors/src/senders.rs) |
| It goes back from the last address in `X-Forwarded-For`, past those of proxies on the list, and takes the first that is not on it. | Test: [`a_request_is_from_the_last_who_is_no_proxy`](../crates/host/doors/src/proxies.rs) |
| its share of the memory for requests, how often it asks, and the [limits of an app](apps.md#limit-how-often-each-may-ask). | Test: [`a_request_that_a_proxy_passes_on_is_of_whom_it_says`](../crates/host/edge/src/tests/clients.rs) |
| An app then sees that one address in `x-forwarded-for`. | Test: [`only_a_known_proxy_is_believed`](../crates/host/edge/src/tests.rs) |
| The number of connections from one address is not limited for a proxy on the list. | Test: [`a_proxy_is_of_no_network`](../crates/host/doors/src/proxies.rs) |

## [GQL and SQL](queries.md)

| Promise | Backed by |
| --- | --- |
| what one writes, the other reads | Test: [`the_same_graph_is_asked_in_both_languages`](../crates/access/query/tests/queries/tables.rs) |
| Every query answers as of one moment, whichever shards hold what it reads. | Test: [`an_answer_is_of_one_moment_while_partitions_move`](../crates/access/query/tests/queries/moved.rs) |
| A change commits on all of its shards or on none. | Model: [`atomic`](../specs/txn/txn.qnt) |
| so a node answers `403` for the other spaces | Test: [`a_node_answers_the_queries_of_a_space_it_is_told_to`](../crates/node/tests/console/apps.rs) |
| Such a request takes effect once, however often it arrives. | Model: [`once`](../specs/grants/edits.qnt); Test: [`what_is_signed_is_done_once`](../crates/access/query/tests/queries/granted/written.rs) |
| `ANY SHORTEST` finds one shortest path between two nodes, and `ALL SHORTEST` every path of that length. | Test: [`made_up_shortest_paths_are_the_shortest_there_are`](../crates/access/gql/tests/queries/made_up/shortest.rs) |
| Several edges after the prefix are one path, and it is the whole of it that counts. | Test: [`a_search_chooses_among_whole_paths_of_several_parts`](../crates/access/gql/tests/queries/made_up/parted.rs) |
| `ANY CHEAPEST` finds one path between two nodes that costs the least in all, and `ALL CHEAPEST` every path that costs as little. | Test: [`made_up_cheapest_paths_are_the_cheapest_there_are`](../crates/access/gql/tests/queries/made_up/cheapest.rs) |
| No path takes an edge whose cost is `NULL`, as when it has no `km`. | Test: [`made_up_cheapest_paths_are_the_cheapest_there_are`](../crates/access/gql/tests/queries/made_up/cheapest.rs) |
| moves those of a larger node too, some at a time | Test: [`a_node_with_too_many_edges_becomes_another_too`](../crates/access/query/tests/queries/statements.rs) |
| It holds when two people add edges at once: if both together would close a cycle, one of them fails. | Test: [`edges_that_are_to_close_no_cycle_close_none`](../crates/access/query/tests/queries/statements.rs) |
| `MATCH (f:Folder {name: 'Photos'}), (g:Folder {name: 'Trips'}) OPTIONAL MATCH back = ANY SHORTEST (g)-[:CONTAINS]->*(f) FILTER back IS NULL INSERT (f)-[:CONTAINS]->(g)` | Test: [`a_query_adds_no_edge_where_there_is_a_way_back`](../crates/access/query/tests/queries/statements.rs) |
| Counts, paths and queries see nothing else. | Test: [`the_rest_of_a_graph_is_not_there`](../crates/access/query/tests/queries/granted/sub_graph.rs) |
| `subGraph` of a part gives what both of them choose. | Test: [`a_part_of_a_part_is_in_both`](../crates/access/query/tests/queries/granted/sub_graph.rs) |
| A change fails if it would leave what it writes outside of the part | Test: [`only_what_is_in_a_part_is_changed`](../crates/access/query/tests/queries/granted/sub_graph.rs) |
| Someone with permissions finds in a part only what they may see. | Test: [`nobody_does_in_a_part_what_they_may_not`](../crates/access/query/tests/queries/granted/sub_graph.rs) |
| Table names ignore case. | Test: [`a_table_keeps_its_name_whatever_the_case_it_is_written_in`](../crates/access/query/tests/queries/tables.rs) |
| Others read and write the graph meanwhile. | Model: [`asIfEveryVertexWereRead`](../specs/indexes/indexes.qnt); Test: [`an_index_is_made_and_dropped_while_others_write`](../crates/access/query/tests/queries/indexes.rs) |
| An index on edges finds the edges and both of their ends | Test: [`edges_of_a_value_are_found_in_their_index_with_both_ends`](../crates/access/gql/tests/queries/lookups.rs) |
| reads only as many edges as the answer needs | Test: [`a_few_edges_of_a_node_are_read_and_no_others`](../crates/access/gql/tests/queries/lookups/beside.rs) |
| With a uniqueness constraint, a statement that makes a second node with the same value fails. | Model: [`oneEach`](../specs/indexes/indexes.qnt); Test: [`a_value_that_only_one_may_have_is_given_once`](../crates/access/query/tests/queries/indexes.rs) |
| An infinite number, and a value without an order, such as NaN, cannot be written to an indexed property. | Test: [`a_value_that_has_no_place_in_an_index_is_not_kept`](../crates/access/gql/tests/queries/edits.rs) |
| Words in double quotes are a phrase, which a text must have as it is written: its words next to one another, in that order, each in the same form. | Test: [`a_phrase_is_told_of_as_its_texts_are`](../crates/search/index/tests/fits.rs) |
| A text counts as soon as it is written. | Test: [`a_text_is_found_as_soon_as_it_is_written_and_until_it_is_gone`](../crates/search/words/tests/words.rs) |
| In a BFT space each member scores the texts itself, and a score holds once `f + 1` of them give the same. | Test: [`the_members_of_a_committee_tell_alike_what_goes_with_words_and_vectors`](../crates/node/tests/console/gql.rs) |
| The 10 above are the nearest 10 of those with that owner. | Test: [`a_query_finds_what_is_nearest_to_something`](../crates/access/gql/tests/queries/declared/indexes/nearest.rs) |
| A vector of your own is found as soon as it is written, and a text once the model has read it. | Test: [`a_node_finds_the_nearest_of_what_a_graph_has`](../crates/node/tests/console/gql.rs) |
| Someone finds the nearest of the nodes they see, and as many as if there were no others. | Test: [`the_nearest_are_of_those_seen`](../crates/access/gql/tests/queries/made_up/viewed/nearest.rs) |
| In a BFT space `SEARCH` finds vectors of your own, but no texts by what they mean: the members may have different models. | Test: [`the_members_of_a_committee_tell_alike_what_goes_with_words_and_vectors`](../crates/node/tests/console/gql.rs) |
| A node is found by either. | Test: [`a_query_finds_what_is_nearest_to_something`](../crates/access/gql/tests/queries/declared/indexes/nearest.rs) |
| The first change to anything that the query read drops it | Test: [`a_result_is_made_of_what_was_read_for_it`](../crates/shard/watches/src/shelf/tests.rs) |
| A query that asks for the time runs each time | Test: [`what_is_of_the_call_alone_is_not_kept`](../crates/procedures/wasm/src/tests/cached.rs) |
| how often each statement was asked on all nodes together | Test: [`what_all_nodes_counted_is_one_line_for_each_statement`](../crates/node/src/client/watch/statements.rs) |
| Statements that differ in values alone are one, with a `?` for each value. | Test: [`statements_that_differ_in_values_alone_are_the_same`](../crates/disk/statements/src/shape.rs) |
| Those of a pipeline share its time evenly | Test: [`commands_are_counted_by_name_with_an_even_share_of_the_time`](../crates/access/doors/resp/src/serve/tests.rs) |
| Each node tells 5,000 statements apart in an hour, and counts all others as `(others)`. | Test: [`those_past_the_room_are_counted_together_until_the_hour_ends`](../crates/disk/statements/src/statements.rs) |
| SQL and GQL are slow from 100 ms on, and a Redis command from 10 ms on. | Test: [`a_slow_one_is_noted_without_its_values`](../crates/disk/statements/src/remarks.rs) |
| A slow SQL or GQL statement tells how many rows, or nodes and edges, it read and by which indexes. | Test: [`what_a_statement_read_is_told_however_it_is_asked`](../crates/access/query/tests/queries/counted.rs) |
| Those of the same statement for the same reason that follow within a minute show as one, with their number and the time of the longest. | Test: [`those_that_fail_alike_are_noted_together`](../crates/disk/statements/src/remarks.rs) |
| It holds no value | Test: [`a_log_tells_why_without_what_the_client_gave`](../crates/access/doors/resp/src/refusal.rs) |
| A statement that is misspelt is not shown here. | Test: [`values_are_noted_while_somebody_asks_for_them`](../crates/disk/statements/src/statements.rs) |
| A statement that waited a second or more for a lock of `pg_advisory_lock` or its like shows with the line `waited for a lock`. | Test: [`what_waited_for_a_lock_for_long_is_noted_and_not_counted`](../crates/disk/statements/src/statements.rs) |
| `oleaph logs @database --request <number>` finds what was noted of it. | Test: [`a_statement_has_the_number_of_the_request_that_asks_it`](../crates/access/query/tests/queries/counted.rs) |
| A PostgreSQL client that is not let in shows as `login`, with the address it came from. | Test: [`who_looks_after_a_database_learns_of_those_who_were_not_let_in`](../crates/access/doors/postgres/src/serve/tests/guarded.rs) |
| a controller has every node keep them for up to an hour | Test: [`values_are_noted_for_a_while_of_the_space_it_was_asked_for`](../crates/disk/statements/src/revealed.rs) |
| A Redis command shows with its arguments, but `AUTH` and `HELLO` never do. | Test: [`commands_are_told_with_their_values_where_somebody_asked_for_them`](../crates/access/doors/resp/src/serve/tests.rs) |
| `--values off` ends it at once. | Test: [`values_are_noted_while_somebody_asks_for_them`](../crates/disk/statements/src/statements.rs) |
| The logs show who asked for it, and when, as `setting`. | Test: [`values_are_noted_while_somebody_asks_for_them`](../crates/disk/statements/src/statements.rs) |
| What someone may not see is answered as if it did not exist | Test: [`what_is_hidden_is_as_if_it_were_gone`](../crates/access/gql/tests/queries/made_up/viewed.rs); Test: [`one_is_answered_as_if_there_were_what_they_may_see`](../crates/access/query/tests/queries/granted.rs) |
| A node is seen by anyone who may see one of its labels, and shows only those labels. | Test: [`a_vertex_shows_only_the_labels_that_are_seen`](../crates/access/gql/tests/queries/made_up/viewed.rs) |
| An edge is seen when its label and both of its ends are. | Test: [`an_edge_is_seen_with_both_of_its_ends`](../crates/access/gql/tests/queries/made_up/viewed.rs) |
| It equals nothing for someone who did not sign. | Test: [`a_condition_of_what_nobody_named_is_never_met`](../crates/access/gql/tests/queries/made_up/viewed/provided.rs) |
| Something is seen if any one permission shows it. | Test: [`all_that_one_permit_asks_is_to_be_so_and_one_of_two_is_enough`](../crates/access/gql/tests/queries/made_up/viewed/provided.rs) |
| `REVOKE` in GQL takes back exactly what was granted, and fails if there is no such grant | Test: [`what_nobody_was_given_is_not_taken_back`](../crates/access/gql/grants/src/lib.rs) |
| Revoking everything does not open it again: then nobody sees anything. | Test: [`once_all_is_taken_back_nobody_sees_anything`](../crates/access/gql/grants/src/lib.rs) |
| A query that starts after a `REVOKE` returned answers under the new permissions | Model: [`asTheyMaySee`](../specs/grants/grants.qnt); Test: [`nobody_reads_a_secret_that_was_written_once_they_may_not`](../crates/access/query/tests/queries/granted.rs) |
| An app chooses whose permissions a query has. | Test: [`an_app_tells_its_caller_what_they_may_see`](../crates/access/query/tests/queries/app/granted.rs) |
| A statement changes nothing at all if any part of it was not granted. | Model: [`permitted`](../specs/grants/edits.qnt); Test: [`who_was_granted_nothing_of_the_kind_changes_nothing`](../crates/access/query/tests/queries/granted/written.rs) |
| nobody can give their post away or take one from someone else | Test: [`everyone_writes_what_is_their_own`](../crates/access/gql/tests/queries/made_up/viewed/written/scenes.rs); Test: [`nobody_makes_something_that_is_not_their_own`](../crates/access/gql/tests/queries/made_up/viewed/written/scenes.rs) |
| Giving a label to a node that exists takes `CREATE` on that label without a condition. | Test: [`a_label_is_given_by_one_who_may_make_anything_with_it`](../crates/access/gql/tests/queries/made_up/viewed/written/scenes.rs) |
| A statement that replaces all properties leaves the hidden ones as they are. | Test: [`what_is_hidden_stays_and_is_as_if_it_were_gone`](../crates/access/gql/tests/queries/made_up/viewed/written.rs) |
| Deleting a node deletes its edges, hidden ones included | Test: [`hidden_edges_go_with_their_vertex`](../crates/access/gql/tests/queries/made_up/viewed/written/scenes.rs) |
| the error would tell which values exist | Test: [`nobody_is_told_by_an_error_of_what_they_do_not_see`](../crates/access/gql/tests/queries/made_up/viewed/written/scenes.rs) |
| In a `bft` space callers change the graph through an app only | Test: [`only_an_app_changes_what_a_committee_keeps_for_someone`](../crates/access/query/tests/queries/edits/led.rs) |
| `REVOKE` takes back everything that it covers | Test: [`what_is_revoked_is_all_that_it_covers`](../crates/access/query/tests/queries/granted/tabled.rs) |
| `ON ALL TABLES` grants on the tables there are now, not on later ones. | Test: [`all_tables_are_those_that_there_are`](../crates/access/gql/src/parsed/permitting/tests.rs) |
| `GRANT` and `REVOKE`, in either language, can be part of a transaction. | Test: [`a_transaction_grants_with_all_else_that_it_does`](../crates/access/query/tests/queries/granted/tabled.rs) |
| `because` names each `GRANT` that shows it, or, for what they do not see, what each one lacks | Test: [`an_owner_is_told_why_a_node_is_hidden`](../crates/access/query/tests/queries/granted/explained.rs) |
| `allowed` is what they get if they ask at that moment | Test: [`what_is_told_is_what_they_see`](../crates/access/query/tests/queries/granted/explained.rs) |
| Without a query it tells, for each label, how many nodes or edges there are, how many of them they see, and which grants are about that label | Test: [`without_a_query_it_is_about_each_label`](../crates/access/query/tests/queries/granted/explained.rs) |
| A sequence is listed only to those who see the column that it belongs to, and `has_sequence_privilege(…, 'USAGE')` says whether they may take its numbers. | Test: [`the_system_tells_of_a_sequence_with_the_column_that_has_its_numbers`](../crates/access/query/tests/queries/granted.rs); Test: [`numbers_are_for_whoever_may_make_or_write_what_has_them`](../crates/access/system/tests/clients/granted.rs) |
| Others see their own and those of `PUBLIC`, and are not told that there is a condition, since that would tell them that something is hidden. | Test: [`another_is_told_what_is_theirs_and_not_that_something_is_hidden`](../crates/access/system/tests/clients/granted.rs) |

## [Redis clients](redis.md)

| Promise | Backed by |
| --- | --- |
| `--redis-db <n>=<name>` adds other spaces, for `SELECT <n>` | Test: [`a_redis_client_selects_a_space_by_its_number`](../crates/node/tests/console/doors/redis.rs) |
| A server that other machines reach does not start until you say who may connect. | Test: [`whom_it_lets_in_is_said_where_others_reach_it`](../crates/node/src/args/doors/redis/tests.rs) |
| Each line opens one space | Test: [`a_password_opens_the_databases_of_its_lines_alone`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| `read` lets it read, and change nothing. | Test: [`a_reader_reads_everything_and_changes_nothing`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| The file holds no password | Test: [`each_opens_the_spaces_of_its_lines_and_no_other`](../crates/access/doors/passes/src/passwords.rs) |
| Take a line out, and the connections that gave its password close at their next command. | Test: [`who_is_taken_off_the_list_is_left`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| A file with a mistake in it changes nothing | Test: [`a_node_lets_in_who_gives_a_password_of_its_file`](../crates/node/tests/console/doors/redis.rs) |
| A client that has not shown one is told `NOAUTH` to everything. | Test: [`a_client_does_nothing_until_it_shows_who_it_is`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| It has a minute to show one | Test: [`who_shows_nothing_is_let_go_after_a_while`](../crates/access/doors/resp/src/serve/tests/guarded.rs) |
| and may send no more than 32 KiB at once until then | Test: [`who_shows_nothing_may_send_little`](../crates/access/doors/resp/src/serve/tests/guarded.rs) |
| After three in a row that are not good, its connection closes. | Test: [`who_shows_what_is_not_good_three_times_is_left`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| A pass opens the one space that it was signed for | Test: [`a_pass_lets_a_writer_into_its_space_while_it_is_good`](../crates/access/doors/resp/src/connection/tests/standing.rs) |
| The same port takes both | Test: [`one_port_speaks_tls_and_not_with_who_is_on_the_machine`](../crates/access/doors/resp/src/serve/tests/guarded.rs) |
| from another machine, one that is not encrypted is refused | Test: [`who_can_be_overheard_is_told_so_before_it_shows_anything`](../crates/access/doors/resp/src/serve/tests/guarded.rs) |
| it is sent to the name that each node has in `--redis-cluster-name` | Test: [`a_gateway_with_a_name_is_reached_by_it`](../crates/access/doors/resp/src/keyspace/cluster/tests.rs) |
| no other write comes between | Test: [`concurrent_increments_apply_once_each`](../crates/checks/sim/tests/sim/direct.rs) |
| An `MSET` over several shards commits all of its keys or none. | Model: [`atomic`](../specs/txn/txn.qnt); Test: [`an_mset_over_two_shards_sets_all_or_none`](../crates/checks/sim/tests/sim/direct.rs) |
| A `DEL` over several shards removes each key on its own. | Test: [`del_removes_keys_on_several_shards_one_by_one`](../crates/access/doors/resp/src/connection/tests.rs) |
| `EXEC` and `WATCH` answer `CROSSSLOT` when their keys are on several shards. | Test: [`keys_watched_or_queued_on_several_shards_are_refused`](../crates/access/doors/resp/src/connection/tests.rs) |
| `EXEC` fails and writes nothing | Test: [`a_failing_command_fails_the_whole_transaction`](../crates/access/doors/resp/src/connection/tests.rs) |
| `GET` of a hash answers nil. `SET NX` over a hash answers `WRONGTYPE`. | Test: [`a_key_holds_a_string_or_a_hash`](../crates/access/doors/resp/src/connection/tests/hash.rs) |
| A request holds at most 64 MiB in all | Test: [`a_request_past_the_limit_is_refused_before_it_arrives`](../crates/access/doors/resp/src/frame.rs) |
| `SCAN` and `KEYS` show only keys that were written through Redis. | Test: [`keys_written_other_ways_are_no_redis_keys`](../crates/access/doors/resp/src/connection/tests.rs) |
| If the sum would leave the bounds, nothing is written and the answer is nil. | Test: [`an_add_within_bounds_spends_only_what_is_there`](../crates/access/doors/resp/src/connection/tests.rs) |
| Inside `MULTI`, a sum out of bounds fails the whole `EXEC`. | Test: [`an_add_out_of_bounds_fails_the_whole_transaction`](../crates/access/doors/resp/src/connection/tests.rs) |
| Whenever a key that it read may hold another value, it is sent `invalidate` with the name of the key. | Model: [`wrongIsTold`](../specs/live/mind.qnt); Test: [`a_redis_client_hears_once_that_what_it_read_changed`](../crates/node/tests/console/doors/redis.rs) |
| It hears so once, until it reads the key again. | Test: [`whoever_read_a_key_hears_once_that_it_changed`](../crates/access/doors/resp/src/connection/tests/tracking.rs) |
| the end of its lifetime | Test: [`a_key_that_runs_out_is_told_of`](../crates/access/doors/resp/src/connection/tests/tracking.rs) |
| For a key that another node leads it answers `MOVED <slot> <addr>` | Test: [`a_key_of_another_gateway_s_slot_is_moved`](../crates/access/doors/resp/src/connection/tests/cluster.rs); Test: [`a_gateway_sends_a_client_to_the_slot_s_leader`](../crates/access/doors/resp/src/keyspace/cluster/tests.rs) |
| If the leader serves no Redis, the node that was asked passes the command on. | Test: [`slots_without_a_leader_with_a_gateway_are_the_gateway_s_own`](../crates/access/doors/resp/src/keyspace/cluster/tests.rs) |

## [Oleaph Search on its own](search-engine.md)

| Promise | Backed by |
| --- | --- |
| takes the place of the one that had the same | Test: [`documents_are_put_and_found`](../crates/access/doors/search/src/tests.rs) |
| After `200`, searches find the documents already. After `202` they are stored, and found a little later. | Test: [`what_is_indexed_later_is_accepted`](../crates/access/doors/search/src/tests.rs); Test: [`what_is_put_is_found_at_once_and_after_the_engine_starts_again`](../crates/node/tests/console/doors/engine.rs) |
| A condition as after `WHERE` in SQL | Test: [`a_filter_finds_what_a_look_at_each_document_finds`](../crates/search/index/tests/filter.rs); Test: [`a_filter_is_true_false_or_unknown_as_in_sql`](../crates/search/index/tests/filter.rs) |
| A request may hold several searches, 50 at most, which are answered together | Test: [`a_search_asks_for_so_much_and_no_more`](../crates/access/doors/search/src/tests.rs); Test: [`several_searches_are_answered_together`](../crates/access/doors/search/src/tests.rs) |
| All rows are copied first, without a lock, and then every change | Test: [`rows_are_copied_and_changes_follow`](../crates/search/follow/tests/postgres.rs) |
| Either side may stop at any time. It goes on where it was, and the documents end up the same as the rows. | Test: [`whichever_side_stops_the_documents_end_as_the_rows`](../crates/search/follow/tests/postgres.rs) |
| A new column, or a change to this file, is copied by itself. | Test: [`a_table_that_is_altered_is_copied_again`](../crates/search/follow/tests/postgres.rs); Test: [`only_what_is_asked_for_is_shown`](../crates/search/follow/tests/postgres.rs) |
| Except on the machine itself, the connection uses TLS | Test: [`what_goes_to_another_machine_is_private_unless_told`](../crates/search/follow/src/wire/address.rs) |
| It never shows a password. | Test: [`what_is_told_of_a_source_has_no_password`](../crates/node/src/client/doors/engine/origins.rs); Test: [`the_password_is_not_shown`](../crates/search/follow/src/wire/address.rs) |
| after a longer stop, everything is compared again | Test: [`a_lost_slot_is_made_again_and_what_is_gone_is_removed`](../crates/search/follow/tests/postgres.rs) |
| `GET /sources` then shows the SQL that removes what was made in the database. | Test: [`a_record_says_how_to_remove_what_was_made`](../crates/search/follow/src/record.rs) |
| Nobody else can change the documents of such an index: the request is refused with `409`. | Test: [`an_index_is_filled_from_a_table_and_follows_it`](../crates/node/tests/console/doors/engine.rs) |
| rows that make no document, which `skipped` counts | Test: [`a_row_that_no_document_can_be_is_counted`](../crates/search/follow/tests/postgres.rs) |
| Without keys, the server answers only programs on its own machine. | Test: [`web_pages_are_turned_away`](../crates/access/doors/search/src/tests.rs); Test: [`a_search_engine_runs_alone_on_this_machine`](../crates/node/src/args/tests.rs) |
| has it ask everyone for a key instead | Test: [`nobody_is_answered_without_a_key_that_holds`](../crates/access/doors/search/src/tests/keys.rs) |
| The answer shows the key once; the server keeps only a hash of it. | Test: [`a_grant_is_kept_without_its_key`](../crates/access/doors/search/src/grant.rs); Test: [`a_key_is_told_once_and_holds_until_it_is_removed`](../crates/access/doors/search/src/tests/keys.rs) |
| A narrowed key only searches, and ends with the key it was made from. | Test: [`a_narrowed_key_finds_what_its_filters_let_it`](../crates/access/doors/search/src/tests/keys.rs) |

## [Search](search.md)

| Promise | Backed by |
| --- | --- |
| A space can index the text of its values and answer searches by words, in Japanese and English, and by meaning. | Test: [`a_document_is_found_by_its_words_until_it_changes`](../crates/search/index/tests/index.rs); Test: [`embeddings_find_passages_that_share_no_word_with_the_query`](../crates/search/index/tests/index.rs) |
| has a model read the best results again and order them | Test: [`a_node_with_a_reranker_reads_what_a_reranked_search_found`](../crates/node/tests/console/search.rs) |
| Properties of the graph's nodes and edges are not searched here. | Test: [`what_tells_of_the_graph_is_not_indexed`](../crates/node/src/chores/index.rs) |
| a node answers only for the spaces that a `--http-search` names, and `403` for others | Test: [`a_node_answers_searches_over_http`](../crates/node/tests/console/search.rs) |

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
| One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB. | Test: [`those_of_one_network_are_from_one_place`](../crates/host/doors/src/network.rs); Test: [`so_many_are_taken_and_so_many_from_one_place`](../crates/net/src/bft/guests.rs); Test: [`what_those_of_one_place_hold_is_bounded`](../crates/net/src/bft/guests.rs) |
| Only that key reads, writes and erases it. | Model: [`asOwnersAsked`](../specs/tenants/tenants.qnt); Test: [`only_its_owner_erases_a_space_and_once`](../crates/meta/src/space/tenants.rs); Test: [`whoever_opens_a_space_reads_and_writes_it_alone`](../crates/node/tests/console/tenants.rs) |
| `erase` deletes everything in it for good. | Model: [`gone`](../specs/tenants/tenants.qnt) |
| It counts as stored until the members delete it, and that deletion is free. | Test: [`a_value_that_expired_costs_its_space_nothing_more`](../crates/node/tests/console/tenants.rs) |
| Anyone may call the apps of a space over HTTP, at a node that has the directory's charter, and need not sign. | Test: [`an_app_of_a_space_that_shares_a_shard_answers_anyone_wherever_that_is`](../crates/node/tests/console/tenants.rs) |
| An app reads and writes the keys of its own space only. | Test: [`an_app_of_an_area_reaches_no_key_outside_its_own`](../crates/storage/src/command/kept/running/tests/area.rs) |
| A signed call that may write runs once, however often the request is sent. | Test: [`a_signed_request_is_to_the_space_by_its_name`](../crates/replication/bft/src/replica/rules/shared/housed.rs) |
| When a space moves to another shard, its apps move with it, and so do their timers. | Test: [`an_app_of_a_space_that_shares_a_shard_answers_anyone_wherever_that_is`](../crates/node/tests/console/tenants.rs); Test: [`a_space_takes_its_timers_along`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| A timer counts as stored until it fires, and firing it costs what a call does. | Test: [`a_timer_of_a_space_fires_once_at_the_first_height_after_its_moment`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| One that comes due while the space has no units left, holds as much as it may, or has not been paid for waits until it may run. | Test: [`a_timer_waits_for_the_share_of_its_space`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| An app may send messages to the other apps of its space, and is told what they replied. | Test: [`an_app_hears_what_another_of_its_space_replied`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| A message waits like a timer, for an hour at most, and costs what the two calls do that it makes. | Test: [`a_message_costs_what_the_two_calls_it_makes_do`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| What an app publishes reaches the WebSockets of its own space that listen, at every node, and goes on to after the space moved. | Test: [`what_an_app_of_a_space_that_shares_a_shard_publishes_reaches_its_space_alone`](../crates/node/tests/console/tenants.rs) |
| A message costs 3 units, and 10 more for each KiB of it. | Test: [`what_an_app_of_a_space_publishes_is_told_as_the_space_s_and_costs_it`](../crates/replication/bft/src/replica/rules/shared/housed/timers.rs) |
| An app may call out over HTTP, and gets the response that `f + 1` members agree on. | Test: [`an_app_of_a_space_is_told_what_enough_members_were_answered_alike`](../crates/replication/bft/src/replica/rules/shared/housed/web.rs) |
| An address inside a private network is refused even if you list it | Test: [`a_guest_s_places_are_those_of_the_web_alone`](../crates/access/http/src/calls/outcall/tests.rs); Test: [`an_app_of_a_space_that_shares_a_shard_does_not_call_the_node_s_own_network`](../crates/node/tests/console/tenants.rs) |
| so is a port below 1024 other than 80 and 443 | Test: [`a_guest_s_places_are_those_of_the_web_alone`](../crates/access/http/src/calls/outcall/tests.rs) |
| A space may wait for 64 at a time | Test: [`an_area_awaits_so_many_answers_at_once`](../crates/storage/src/command/kept/running/tests/area.rs) |
| The app is told `TimedOut` after a minute. | Test: [`an_app_of_a_space_waits_a_minute_for_the_web`](../crates/replication/bft/src/replica/rules/shared/housed/web.rs) |
| Each answer that a member gets costs 5 units, and 1 more for each KiB of it. | Test: [`each_answer_of_a_member_costs_the_space`](../crates/replication/bft/src/replica/rules/shared/housed/web.rs) |
| A request carries the same `Idempotency-Key` wherever its space moves. | Test: [`a_space_takes_what_it_asked_the_web_along`](../crates/replication/bft/src/replica/rules/shared/housed/web.rs) |
| [Daemons](daemons.md#apps-of-a-bft-space) of other spaces call the apps once the owner lets them in. | Test: [`a_daemon_calls_and_answers_an_app_of_a_space_that_shares_a_shard`](../crates/node/tests/console/daemon.rs) |
| The replies to the message that a daemon works on count as stored, and may take 1 MiB, not the 16 MiB of elsewhere. | Test: [`a_turn_that_keeps_as_much_as_it_may_makes_no_more_calls`](../crates/storage/src/command/kept/area/turns.rs) |
| An app may [ask something of a daemon](daemons.md#requests-from-a-bft-space) of another space, once the owner lets that in, and is told its response as elsewhere. | Test: [`a_daemon_calls_and_answers_an_app_of_a_space_that_shares_a_shard`](../crates/node/tests/console/daemon.rs) |
| A request counts as stored until it is answered, and waits for that like a timer. | Test: [`an_app_of_a_space_is_told_what_its_daemon_answered`](../crates/replication/bft/src/replica/rules/shared/housed/mails.rs) |
| A request that waits goes along when the space moves, and is answered once all the same. | Test: [`a_mail_goes_where_its_space_goes_and_the_next_is_numbered_after_it`](../crates/replication/bft/src/replica/rules/shared/housed/mails.rs) |
| A daemon that the owner lets in no more gets none of them. The app is told `unknown` at once. | Test: [`only_a_daemon_that_the_space_lets_in_is_asked`](../crates/replication/bft/src/replica/rules/shared/housed/mails.rs) |
| A publisher puts versions of one app of the space in place without the owner's key. | Test: [`a_machine_puts_an_app_in_a_space_that_shares_a_shard_wherever_that_is`](../crates/node/tests/console/apps/deploying.rs); Test: [`a_machine_puts_versions_of_an_app_of_a_space_in_place`](../crates/replication/bft/src/replica/rules/shared/housed/publishing.rs) |
| jobs of GitHub Actions on github.com or GitLab CI on gitlab.com | Test: [`a_ci_job_publishes_once_the_members_saw_its_service_s_key`](../crates/replication/bft/src/replica/rules/shared/housed/publishing.rs) |
| A step that a CI job takes costs the space what the owner's own would. | Test: [`a_step_that_the_shard_took_counts_once`](../crates/replication/bft/src/replica/rules/shared/housed/publishing.rs) |
| The owner reads [what an app printed](apps.md#read-its-logs) with `oleaph logs`, as in other `bft` spaces, and nobody else does but the operator of a node, at its console. | Test: [`the_owner_alone_reads_what_an_app_of_a_space_that_shares_a_shard_logged`](../crates/node/tests/console/tenants.rs) |
| A node keeps up to 64 MiB for all the apps of such a space together, and at most 64 KiB a second. | Test: [`a_space_that_shares_a_shard_has_a_part_of_that`](../crates/disk/logs/src/limits.rs) |
| When the space moves, what its apps printed before stays on the nodes of the shard it was on, for 7 days, and `oleaph logs` shows that too. | Test: [`the_owner_reads_what_an_app_logged_before_its_space_moved`](../crates/node/tests/console/tenants.rs) |
| sends the logs of such a space on too. | Test: [`the_owner_alone_reads_what_an_app_of_a_space_that_shares_a_shard_logged`](../crates/node/tests/console/tenants.rs) |
| It goes on when the space moves, and sends what was logged before that and not sent by then. | Test: [`what_an_app_logged_is_sent_on_when_its_space_moves`](../crates/node/tests/console/tenants.rs) |
| [Migrations](apps.md#change-the-data-an-app-keeps) work as in other `bft` spaces. | Test: [`an_app_of_a_space_that_shares_a_shard_changes_its_data_and_goes_back`](../crates/node/tests/console/tenants.rs) |
| The shard's members rewrite the data of an app that changed its format bit by bit, and each step costs what a call does. | Test: [`the_members_rewrite_what_an_app_of_a_space_keeps`](../crates/replication/bft/src/replica/rules/shared/housed/rewriting.rs) |
| A space that moves meanwhile goes on where it was. | Test: [`a_space_that_moves_goes_on_with_its_data_there`](../crates/replication/bft/src/replica/rules/shared/housed/rewriting.rs) |
| its shard has it go on or back by itself, as in a shard of its own. | Test: [`a_version_goes_on_and_back_by_itself_in_a_space_that_shares_a_shard`](../crates/node/tests/console/apps/rollout.rs); Test: [`a_version_goes_on_by_itself_in_its_space_alone`](../crates/replication/bft/src/replica/rules/shared/housed/rollouts.rs) |
| How far it is moves with the space, and counts as stored. | Test: [`a_version_goes_on_where_its_space_moves`](../crates/replication/bft/src/replica/rules/shared/housed/rollouts.rs); Test: [`what_is_kept_of_a_version_counts_for_its_space`](../crates/replication/bft/src/replica/rules/shared/housed/rollouts.rs) |
| of its apps itself, the last 32 changes of each. | Test: [`a_space_tells_who_gave_its_apps_which_versions`](../crates/replication/bft/src/replica/rules/shared/housed/history.rs) |
| Everybody can open a `shop`, and each gets a different tag. | Test: [`a_directory_that_tags_names_gives_each_owner_their_own`](../crates/meta/src/space/tenants.rs) |
| `open shop` again: you get the space you have, not another | Test: [`a_directory_that_tags_names_has_one_for_each_who_asks`](../crates/access/client/src/client/tenant/tests.rs) |
| No tag is ever given twice. | Test: [`a_tagged_name_does_not_come_back_and_what_it_was_asked_for_by_does`](../crates/meta/tests/global/tenants.rs) |
| The name you ask for has at most 55 characters. | Test: [`a_name_leaves_room_for_its_tag`](../crates/meta/src/space/tenants/naming.rs) |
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
| The space then holds what it held at that moment | Model: [`kept`](../specs/tenants/tenants.qnt); Test: [`the_owner_takes_a_space_back_to_a_moment_and_forward_again`](../crates/node/tests/console/tenants.rs) |
| the other spaces on its shard stay as they are | Model: [`kept`](../specs/tenants/tenants.qnt); Test: [`the_owner_takes_a_space_back_to_a_moment_and_forward_again`](../crates/node/tests/console/tenants.rs) |
| If its nodes are not the ones that keep the archive, they need the keys of those with `--client`, as [above](shared-shards.md#set-it-up). | Test: [`a_space_comes_back_on_other_nodes_from_the_one_archive_there_is`](../crates/node/tests/console/tenants.rs) |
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

## [Oleaph Storage](storage.md)

| Promise | Backed by |
| --- | --- |
| an app can change it in the same transaction as the rest of its data | Test: [`a_failed_procedure_writes_nothing`](../crates/procedures/wasm/src/tests.rs); Test: [`an_app_puts_reads_lists_and_deletes_the_objects_of_its_bucket`](../crates/procedures/wasm/src/tests/objects.rs) |
| The bodies of larger ones are cut into chunks of 1 MiB, which are stored separately | Test: [`a_body_past_the_entry_lies_in_chunks_of_a_mebibyte`](../crates/access/objects/src/tests.rs) |
| The leader picks a code by the number of such nodes | Test: [`a_chunk_outlasts_the_loss_of_its_spare_pieces`](../crates/disk/pieces/src/tests.rs); Test: [`the_code_goes_by_how_many_keepers_there_are`](../crates/meta/src/nodes/keepers/tests.rs); Test: [`a_large_object_outlives_two_of_the_six_nodes_that_keep_its_pieces`](../crates/node/tests/console/objects/pieces.rs) |
| no more of them share a region or a data center than may be lost | Test: [`a_region_holds_no_more_than_may_be_lost`](../crates/meta/src/nodes/keepers/tests.rs) |
| A write returns once enough pieces are on disk to make the chunk again after a minority of the shard's replicas is lost. | Model: [`outlasts`](../specs/pieces/pieces.qnt) |
| the replicas keep the chunk whole and the pieces are made later | Test: [`chunks_kept_whole_turn_into_pieces_once_there_are_keepers`](../crates/access/objects/tests/chunks.rs) |
| pieces move to their new places first, and the old ones are deleted once everyone holds theirs | Test: [`a_piece_stays_until_every_other_is_where_it_is_to_be`](../crates/access/objects/tests/chunks.rs) |
| `dismiss <id>` gives up a node that is gone for good | Test: [`a_node_that_offers_room_is_a_keeper_until_it_is_dismissed`](../crates/node/tests/console/objects.rs) |
| Each member then cuts its own piece, and deletes the whole chunk once all members have theirs. | Test: [`members_of_a_committee_cut_the_whole_into_a_piece_each`](../crates/access/objects/tests/chunks.rs); Test: [`the_members_of_a_committee_keep_a_piece_each_of_a_large_object`](../crates/node/tests/console/objects/pieces.rs) |
| While a member is down, the whole chunks stay. | Test: [`members_of_a_committee_cut_the_whole_into_a_piece_each`](../crates/access/objects/tests/chunks.rs) |
| Nodes check that the others still have their pieces. | Test: [`keepers_show_each_other_that_they_have_their_pieces`](../crates/access/objects/tests/chunks.rs); Test: [`members_of_a_committee_and_replicas_show_that_they_have_theirs`](../crates/access/objects/tests/chunks.rs) |
| A piece that could not be shown twice, a day or more apart, counts as failing. | Model: [`honestPass`](../specs/audit/audit.qnt); Test: [`a_node_fails_once_it_had_a_day`](../crates/access/objects/src/chunks/auditing.rs); Test: [`a_keeper_that_lost_a_piece_fails_unless_it_mends_it_within_a_day`](../crates/access/objects/tests/chunks.rs) |

## [Tables](tables.md)

| Promise | Backed by |
| --- | --- |
| The declaration then holds for writes in GQL as well as in SQL. | Test: [`whoever_writes_keeps_to_a_table_in_either_language`](../crates/access/query/tests/queries/declared.rs) |
| Others go on reading and writing meanwhile. | Test: [`a_table_is_declared_while_others_write`](../crates/access/query/tests/queries/declared.rs) |
| A value that does not fit, a missing value in a `NOT NULL` column, or an edge between the wrong tables fails the statement, and nothing changes. | Model: [`eachKeepsToIt`](../specs/tables/tables.qnt); Test: [`edges_go_between_the_rows_they_are_declared_to`](../crates/access/gql/tests/queries/declared.rs); Test: [`whoever_writes_keeps_to_a_table_in_either_language`](../crates/access/gql/tests/queries/declared.rs) |
| End the declaration with `STRICT` to refuse them. | Test: [`a_strict_table_has_nothing_but_its_columns`](../crates/access/gql/tests/queries/declared.rs) |
| If one cannot be, the declaration is undone and no value changes. | Test: [`what_was_there_is_made_to_keep_to_a_table_or_there_is_none`](../crates/access/gql/tests/queries/declared.rs) |
| `CHECK (price > 0)` refuses rows for which the condition is false. A row whose missing value leaves it unknown passes. | Test: [`a_row_for_which_a_condition_is_false_does_not_come_to_be`](../crates/access/gql/tests/queries/declared/conditions.rs) |
| `DROP TABLE` takes a table away with all of its rows at one moment, however many there are. | Model: [`noneIsSeen`](../specs/tables/tables.qnt); Test: [`a_table_goes_with_its_rows`](../crates/access/gql/tests/queries/declared.rs); Test: [`what_is_left_of_a_large_table_is_there_for_nobody`](../crates/access/query/tests/queries/declared.rs) |
| The rows of a large table that was dropped or emptied give their room back little by little, while others read and write. | Model: [`noneIsLeft`](../specs/tables/tables.qnt); Test: [`what_is_left_of_a_large_table_is_there_for_nobody`](../crates/access/query/tests/queries/declared.rs) |
| `DROP COLUMN` removes the declaration, and the values stay as properties. | Test: [`a_table_gets_and_loses_columns`](../crates/access/gql/tests/queries/declared.rs) |
| `TRUNCATE task` empties a table at one moment, however many rows it has, and `RESTART IDENTITY` has its numbers begin anew. | Test: [`a_large_table_that_is_emptied_is_as_it_was_but_for_its_rows`](../crates/access/query/tests/queries/declared/renames.rs) |
| `DROP TABLE team, person` drops all of them or none, whatever they need of each other. | Test: [`all_of_it_goes_whatever_it_needs_of_each_other`](../crates/access/gql/tests/queries/declared/gone.rs); Test: [`none_of_it_goes_where_one_of_it_is_needed_or_is_not_there`](../crates/access/gql/tests/queries/declared/gone.rs) |
| Rows with a NULL among those columns may repeat. | Test: [`a_row_shares_no_key_of_several_and_a_null_with_none`](../crates/access/gql/tests/queries/declared.rs) |
| allow only values that the other table has | Model: [`eachIsThere`](../specs/references/references.qnt); Test: [`a_row_names_only_what_is_there`](../crates/access/gql/tests/queries/declared/references.rs) |
| The check comes at the end of the statement, or of the transaction with `DEFERRABLE INITIALLY DEFERRED`. | Test: [`a_statement_is_looked_at_as_a_whole`](../crates/access/gql/tests/queries/declared/references.rs); Test: [`some_wait_until_all_is_over`](../crates/access/gql/tests/queries/declared/references.rs) |
| A node at the end of an edge cannot be deleted, unless the edge table says `ON DELETE CASCADE`. | Test: [`edges_go_between_the_rows_they_are_declared_to`](../crates/access/gql/tests/queries/declared.rs) |
| With `NOT VALID`, a check or a foreign key binds the rows that are written from then on, and those that are there are not read. | Test: [`a_condition_binds_what_is_written_and_later_all`](../crates/access/gql/tests/queries/declared/conditions.rs) |
| With `USING INDEX`, a unique index that is there becomes a key of its table, as in `ALTER TABLE task ADD PRIMARY KEY USING INDEX task_id`. | Test: [`an_index_comes_to_be_of_a_key`](../crates/access/gql/tests/queries/declared/keys.rs) |
| an index that starts with `src` or `dst` keeps the edges of each node in order | Test: [`the_edges_of_a_node_have_an_index_of_their_own`](../crates/access/gql/tests/queries/declared/keys.rs) |
| No number repeats | Model: [`inTurn`](../specs/numbers/numbers.qnt); Test: [`a_column_numbers_the_rows_that_say_nothing_of_it`](../crates/access/query/tests/queries/declared.rs) |
| A `GENERATED ALWAYS` column takes a value only from `COPY` and from `INSERT … OVERRIDING SYSTEM VALUE` | Test: [`rows_keep_the_numbers_that_they_come_with`](../crates/access/doors/postgres/src/serve/tests/copying.rs); Test: [`a_column_that_numbers_for_good_takes_no_other_number`](../crates/access/gql/tests/queries/declared.rs); Test: [`a_row_may_say_that_it_keeps_its_number_or_has_another`](../crates/access/gql/tests/queries/declared.rs) |
| A rollback gives no number back and takes no `setval` back. | Test: [`a_transaction_that_is_undone_gives_no_number_back`](../crates/access/doors/postgres/src/serve/tests/numbers.rs) |
| they compare and sort in the order that the type says | Test: [`labels_are_in_the_order_that_their_type_says`](../crates/access/gql/tests/queries/declared/enums.rs) |
| `RENAME VALUE` writes the rows that have the label anew, and is refused while a condition or a view says the label | Test: [`a_label_may_be_another`](../crates/access/gql/tests/queries/declared/enums.rs); Test: [`a_label_stays_that_a_condition_or_a_view_says`](../crates/access/gql/tests/queries/declared/enums.rs) |
| A type that a condition or a view names keeps its name. | Test: [`a_type_keeps_the_name_that_a_condition_says`](../crates/access/gql/tests/queries/declared/enums.rs); Test: [`a_type_that_only_an_expression_names_stays_too`](../crates/access/gql/tests/queries/declared/enums.rs) |
| A row with a label that the other lacks has it refused. | Test: [`a_type_is_made_anew_with_fewer_labels`](../crates/access/gql/tests/queries/declared/enums.rs) |
| A type with columns of it cannot be dropped, unless the statement says `CASCADE`, which drops the columns. | Test: [`a_type_stays_as_long_as_what_is_of_it`](../crates/access/gql/tests/queries/declared/enums.rs) |
| PostgreSQL's clients are told that the values are texts. | Test: [`labels_go_as_texts`](../crates/access/doors/postgres/src/serve/tests/tables/enums.rs) |
| Every value of a column of one keeps to its rules, and so does what is `CAST` to it. | Test: [`a_column_has_only_what_its_domain_allows`](../crates/access/gql/tests/queries/declared/columns/domains.rs) |
| What is there already is held against it: a new rule that some row does not meet is refused. | Test: [`a_domain_comes_to_hold_back_only_what_no_row_has`](../crates/access/gql/tests/queries/declared/columns/domains.rs) |
| SQL reads its query in its place, together with what the statement asks | Test: [`a_view_that_looks_for_one_value_goes_by_the_index`](../crates/access/gql/tests/queries/declared/views.rs) |
| Rows cannot be changed through a view. | Test: [`a_change_reads_views_but_changes_none`](../crates/access/gql/tests/queries/declared/views.rs) |
| Columns that its tables get later are not in it, not even where it says `SELECT *`. | Test: [`a_view_means_what_it_did_after_its_tables_have_more_columns`](../crates/access/gql/tests/queries/declared/views.rs) |
| What it reads cannot be dropped, nor change its type, unless the statement says `CASCADE`, which drops the view. | Test: [`what_a_view_reads_stays_as_long_as_it_does`](../crates/access/gql/tests/queries/declared/views.rs) |
| To whoever may not see one of the tables or columns that it reads, the view itself is not there. | Test: [`views_and_types_are_told_to_whoever_sees_what_they_are_of`](../crates/access/gql/tests/queries/declared/comments.rs); Test: [`the_system_tells_of_the_tables_that_one_may_see`](../crates/access/query/tests/queries/granted.rs) |
| `CREATE OR REPLACE VIEW` keeps the columns that there are and may add more after them. | Test: [`a_view_may_take_the_place_of_another`](../crates/access/gql/tests/queries/declared/views.rs) |
| A function is called wherever an expression may be, and does what its query says. | Test: [`a_call_is_what_the_query_of_the_function_says`](../crates/access/gql/tests/queries/declared/functions/values.rs) |
| A function opens nothing up: whoever calls it needs the permissions that the tables ask for. | Test: [`whoever_may_not_see_what_a_function_reads_has_no_such_function`](../crates/access/gql/tests/queries/declared/functions/values.rs) |
| A function that something calls stays. | Test: [`a_function_that_something_calls_stays_or_takes_that_along`](../crates/access/gql/tests/queries/declared/functions/values.rs); Test: [`rows_on_every_shard_go_by_functions`](../crates/access/query/tests/queries/declared/together/functions.rs) |
| A function that gives the rows of a table goes with the table. | Test: [`the_rows_of_a_table_need_that`](../crates/access/gql/tests/queries/declared/functions/rows.rs) |
| A function in PL/pgSQL gives what its steps come to, one after another. | Test: [`a_call_is_what_the_steps_come_to`](../crates/access/gql/tests/queries/declared/functions/steps.rs) |
| What one raises fails the statement, with the message that it says. | Test: [`what_a_function_raises_fails_the_statement_where_it_is_reached`](../crates/access/gql/tests/queries/declared/functions/steps.rs) |
| A variable may be a whole row: a `RECORD` has the columns of whatever row it is given last, and one of the type `person` or `person%ROWTYPE` those of the table `person`. | Test: [`a_variable_may_be_a_whole_row`](../crates/access/gql/tests/queries/declared/functions/records.rs) |
| With `INTO STRICT` the query has to give one row, and `ASSERT` fails where its condition is not true. | Test: [`what_has_to_be_true_is`](../crates/access/gql/tests/queries/declared/functions/records.rs) |
| `PERFORM` computes what a query gives for all of its rows, and keeps none of it. | Test: [`what_is_performed_is_done_for_every_row`](../crates/access/gql/tests/queries/declared/functions/records.rs) |
| Where a step between `BEGIN` and `EXCEPTION` fails, the first `WHEN` that names the error says what to do instead. | Test: [`the_first_that_names_an_error_says_what_to_do`](../crates/access/gql/tests/queries/declared/functions/errors.rs) |
| Variables keep what they had by then. | Test: [`variables_keep_what_they_had`](../crates/access/gql/tests/queries/declared/functions/errors.rs) |
| The error says what it is by `SQLSTATE`, `SQLERRM` and `GET STACKED DIAGNOSTICS`, and `RAISE` alone raises it again: | Test: [`an_error_says_what_it_is`](../crates/access/gql/tests/queries/declared/functions/errors.rs) |
| `GET DIAGNOSTICS n = ROW_COUNT` gives the number of rows of the last query. | Test: [`a_function_is_told_how_many_rows_there_were`](../crates/access/gql/tests/queries/declared/functions/errors.rs) |
| The steps of a loop are taken again and again: those of `LOOP` until one of them says `EXIT`, those of `WHILE` as long as its condition is true, and those of `FOR` and `FOREACH` for each number, row or entry of an array. | Test: [`loops_go_on_until_they_are_told_to_end`](../crates/access/gql/tests/queries/declared/functions/loops.rs) |
| `a[2] := 5` changes an entry of an array or a field of a document, and `who.age := 5` a column of a row. | Test: [`a_part_of_a_variable_is_given_a_value`](../crates/access/gql/tests/queries/declared/functions/given.rs) |
| A loop may go through the rows of a query, and ask others in each of its turns. | Test: [`a_loop_goes_through_rows_and_asks_for_others`](../crates/access/gql/tests/queries/declared/functions/loops.rs) |
| `RETURN QUERY` gives the rows of a query and `RETURN NEXT` one row, each after those that the function gave before. | Test: [`steps_give_one_row_after_another`](../crates/access/gql/tests/queries/declared/functions/given.rs) |
| Where the function raises an error, it gives no row before that. | Test: [`what_is_raised_comes_before_any_row`](../crates/access/gql/tests/queries/declared/functions/given.rs) |
| A trigger sees each row before it is written, and what it makes of the row is what is written. | Test: [`a_row_is_what_its_triggers_make_of_it`](../crates/access/gql/tests/queries/declared/functions/triggers.rs) |
| Nothing is done to a row of which one returns `NULL`. | Test: [`a_row_is_left_out_where_a_trigger_returns_nothing`](../crates/access/gql/tests/queries/declared/functions/triggers.rs) |
| The triggers of a table see it in the order of their names, each as the one before left it. | Test: [`triggers_see_a_row_in_the_order_of_their_names`](../crates/access/gql/tests/queries/declared/functions/triggers.rs) |
| Whether a row is there already goes by what the triggers make of the new one. | Test: [`a_row_is_there_already_by_what_its_triggers_make_of_it`](../crates/access/gql/tests/queries/declared/functions/triggers.rs) |
| A trigger `AFTER` a statement is called once all of its rows are written, for each of them or, with `FOR EACH STATEMENT`, once. | Test: [`triggers_are_called_once_rows_are_written`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| `REFERENCING` names tables of all the rows as they were and as they are. | Test: [`a_trigger_reads_all_rows_that_were_written`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| Where a trigger fails, nothing of the statement is done. | Test: [`a_trigger_keeps_rows_from_being_written`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| `RETURNING` has the rows as the statement wrote them. | Test: [`what_a_statement_returns_is_what_it_wrote`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| What one writes has the triggers of that table called in turn, before its next statement. | Test: [`triggers_have_others_called`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| Triggers that have one another called without an end are stopped. | Test: [`triggers_without_an_end_are_stopped`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| What a trigger does in a loop is done for one row after another, if it writes anything. | Test: [`a_trigger_does_something_again_and_again`](../crates/access/gql/tests/queries/declared/functions/loops.rs) |
| A trigger does what it does for whoever wrote the rows, who has to be allowed that as well. | Test: [`a_trigger_does_what_someone_may_do`](../crates/access/gql/tests/queries/declared/functions/after.rs) |
| show it to those who may see what it is on | Test: [`the_system_tells_of_the_tables_that_one_may_see`](../crates/access/query/tests/queries/granted.rs) |
| Values outside are kept apart, as are those of a second edge that has the same ends and the same value. | Test: [`what_does_not_fit_is_kept_apart`](../crates/access/gql/tests/queries/declared/columns/inline.rs) |
| Rows written at the same time neither repeat nor fail. | Test: [`what_queries_at_once_insert_conflicts_with_what_the_others_did`](../crates/access/query/tests/queries/edits.rs) |
| Each reads the data as it was before the whole statement, and learns of the others' changes only from the rows they return. | Test: [`changes_beside_a_statement_do_what_postgresql_has_them_do`](../crates/access/gql/tests/queries/tables/changing/asides.rs) |
| It cannot be changed, and no column can be named `_id`. | Test: [`a_table_has_a_column_called_id_beside_what_the_database_calls_a_row`](../crates/access/gql/tests/queries/declared.rs) |
