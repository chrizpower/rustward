# SQLite maintenance

This guide covers implemented SQLite operations and release checks.
See the [temporary index](readme.md) for its transfer and removal conditions.
[Gravity](../GRAVITY.md) owns policy. For backup protection, restore decisions
and first use, see [operations](operations.md).

## Planned restart

1. Keep a verified administrator backup outside state. Use the service account
   and the same mount, private directory and configuration throughout.
2. Send `shutdown` or SIGTERM. Wait for active runs and permits to finish.
   Allow for task timeouts and cleanup before the manager kills the service.
3. Restart with the new release. No separate command is needed. Startup locks
   state, verifies compatibility and applies eligible changes offline.
   The service log reports preparation stages and step IDs. Check the dispatch
   pause, schedule gaps and outstanding reviews before resuming. Rustward
   skips missed occurrences.

For deployment automation or investigation, run these commands from the
configuration directory. They never initialize an installation.

```sh
rustward state status rustward.toml
rustward state verify rustward.toml
rustward state upgrade rustward.toml
```

- `status` is read-only. Inspect the installation ID, compatibility, pending
  steps, automatic setting, restore hold, recovery point and last background
  check. `upgrade_ready` reports preliminary checks. A running owner blocks
  offline work. A null compatibility result means Rustward could not verify
  the format. If inspection fails, check the exit code and diagnostic.
- `verify` is read-only and needs exclusive ownership. It checks integrity,
  foreign keys, stored instructions, execution and review evidence, and
  retained output against saved sizes. It cannot authenticate output
  contents against same-size edits. A hot journal needs writer recovery.
- `upgrade` uses startup preparation offline. It verifies even when no step
  is pending. It reports completed steps. Set `automatic_upgrade = false`
  in `[storage]` for manual control. If a restart reports a pending upgrade,
  stop the service, run the command and restart. The setting can stay false.
  An offline upgrade preserves every restore decision and keeps the hold.
  Finish review and release separately. Use the existing configuration
  and review procedures. Never edit SQLite to unblock execution.

## Blocked preparation

- If active work needs recovery before conversion, use the previous compatible
  release with the recorded supervisor. Reconcile effects, drain and retry.
  If a restore is held, inspect `state reviews`. Kept runs still need current
  credential access. Never keep a queued run with one-time delivery.
- Check mount, path, service ownership and modes. Do not recreate the first-use
  file. Keep the database, journal, installation, output and recovery directory
  together. Do not delete or copy individual files to force a retry.
- A pending conversion currently allows up to 64 MiB of database pages and
  25,000 runs plus acknowledgements in total. Reserve at least four times
  the database file size plus 16 MiB free on the state filesystem. This
  allowance covers a private copy, rollback journal, growth and working
  space for the tested sequence. Check quotas and other writers separately.
  Above the limits keep the compatible release and qualify a larger bound
  or a separate offline conversion. Unchanged formats have no conversion cap.
- After an interruption, correct the storage problem and retry the same
  release. SQLite can undo an incomplete transaction. Rustward checks the
  history, catalog and identity, compares original records with the protected
  point before retry, or verifies the complete target. Ambiguity or a failed
  cleanup blocks activation. Preserve the evidence for investigation. At most
  one private copy is needed. It excludes output and administrator backups.
  Never restore it manually. A dispatch pause still permits admission.

## Interrupted output removal

Restart with the same release and state directory. Leave dispatch paused.
Startup and offline `state upgrade` finish authorized removal before the
full check, conversion or service activation. No queued work is necessary.
`state status` reports `output_cleanup_pending`. A null value means Rustward
could not inspect the files. Neither status nor verify repairs state.
Verification and backup refuse pending cleanup. After recovery, stop the
service before running either offline command.

Both age-based retention and output reclamation check a batch of at most
32 completed runs under the writer lock. Rustward verifies retained sizes,
cleanup and review evidence. Before removing charged output, it writes a
private record, syncs it, publishes it as `maintenance/output-cleanup`
and syncs the directory. An unpublished staging file authorizes nothing.
The record uses a separate HMAC domain with the issuer secret. It binds the
installation and issuer generation to the selected runs, their completion
and all saved execution evidence, directory and stream identities, sizes,
stream change times and SHA-256 digests. Hashing uses a 32 KiB buffer and
reads each stream once under the writer lock. It detects changes after
authorization. It cannot prove the original contents before authorization.

After interruption Rustward checks the database and all other output.
It accepts only the recorded removal order, with standard output first.
It removes any remaining authorized streams and syncs the directories
before it releases their charges. It retires the record after SQLite
commits. If the commit already succeeded, it confirms the result without
charging or deleting again. Recovery never deletes history. Normal expiry
checks age again. A restore hold or an upgrade copy cannot coexist with
unfinished cleanup. Backups exclude cleanup records. Restore changes the
installation and issuer, so a copied record cannot authorize removal.

**Unexpected loss invokes P06.** A missing file, its age and a saved byte
count cannot prove permission. This includes losses before this fix.
Preserve the entire installation. Check the original mount, ownership
and storage. Retry after correcting the cause. If evidence or data is
lost, restore a verified administrator backup to a new private directory,
reconcile later work and complete restore review before release. Without
a reliable backup, keep the service stopped for investigation. Do not
delete maintenance files, edit SQLite or create replacement output.

## Periodic checks

Startup checks execution-critical records. Full checks run on a private
SQLite snapshot at first service use and 24 hours after success. Check
`verification` in status for stage, runs checked, times in Unix milliseconds,
last success and failure. Interrupted work starts again. Busy, space and
deadline deferrals retry after one hour. Check storage and arrange offline
verification if deferrals continue. An integrity or storage failure invokes
P06. Repair the cause before restart. A recorded failure requires a full
check before activation.

One worker copies up to 256 KiB per step, permits up to 512 MiB of copying
including retries and allows 120 seconds cooperatively. It needs room for
a snapshot up to 256 MiB plus 64 MiB free. Larger databases require offline
checks. A blocked system call can exceed the deadline. The worker checks
retained streams and accounts for concurrent retention. The emergency
stop mechanism remains independent.

## Compatibility and rollback

| Source | Target | Release check |
| --- | --- | --- |
| Development schema 14 or pre-integration SQLite | 0.10.0 | Refuse. Use a separate installation. |
| Integrated 0.9.0 | 0.10.0 | Same baseline. Check ordinary use, previous reader, backup and restore. |
| Integrated baseline | Test index, then test arguments | Check direct and consecutive upgrades, changed identity encoding and compatible restore. Earlier readers must refuse upgraded state. |
| Each stable release from 1.0 | Later release in the same major | Require direct upgrade and same-backend restore. Qualify every distinct catalog and stored format, the oldest release and the previous executable. |

Use a previous executable only with explicit release evidence for the
actual schema, documents, configuration and recovery state. Never downgrade
with pending cleanup. Version 0.9.0 cannot interpret the cleanup record.
Finish recovery and verify state with this release first. The 0.9.0
configuration reader cannot parse `automatic_upgrade`. Remove that optional
setting before a qualified return to 0.9.0. Prefer a corrected release.
Otherwise restore a verified administrator backup to a new directory,
reconcile all work since the backup and review before release. Across
majors use a documented bridge release if one exists. Otherwise restore
under a compatible version of the source major and keep that installation
until a supported path exists. No reverse migration is provided.

## Release qualification

Run `just check`, `just recovery-test`, `just telemetry-test` and both
acceptance profiles. Use a verified private synthetic freeze and a fresh
private artifact directory. Keep the synthetic binaries out of packages.

```sh
bash tests/lifecycle-build.sh "$work/build"
python3 -I -B tests/lifecycle.py "$freeze/build/rustward" "$freeze/fixture/archive" \
  "$work/build/cli1" "$work/build/cli2" "$work/matrix"
```

The matrix restores to new destinations. It checks held decisions, a
25,000-run conversion, refusal at 25,001, process death, read-only inspection,
retry and previous-reader refusal. It samples allocated blocks every 2 ms.
Record time, peak disk, retry and manager limits on representative storage
before accepting a real step. The test formats exercise the runner only.
Freeze each step's SQL, Rust conversion input, typed vectors and checksum.
Classify every pending sequence for offline use and require a verified
point. Test fresh and upgraded catalogs and triggers, old key retries,
retention, scheduling, review and rollback. Never use these fixtures to
claim power-loss durability or a deployment deadline.
