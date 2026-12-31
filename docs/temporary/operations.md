# Operational contracts

See [service startup](../../README.md#start-and-control-the-service).
Keep this working reference until maintained administrator instructions
and deployment checks cover these contracts.

## Application-state management

On 31 December 2026 the user selected automatic initialization with an
installation identity. One private application-state directory holds
`installation`, `output/`, `recovery/`, `maintenance/` and, for SQLite,
`state.db`. Keep administrator backups separate. Use a service-owned
directory with mode 0700. Keep all its members on the same mount. Keep
work on a separate filesystem or in a distinct directory on the same
mount. Apply the same rule to task and schedule roots. Use distinct
trees and a normalized state path without `.` or `..` components.
Validation and reload reject overlapping paths. If state is missing or
inaccessible, validation checks paths only. It never creates state.
Check mounts again after provisioning. Do not replace, move or link state members.

Use the [first-use procedure](../../README.md#start-and-control-the-service).
The one-use file contains the absolute directory path and one newline.
The service locks the root, creates its layout and takes `maintenance/lock`.
It syncs the path and random identity in `maintenance/pending`, removes
`new-installation` and syncs the root before it creates the database.
It commits the identity, schema and history together, then publishes
`installation` by renaming the pending record.

After interruption, restart with the same path and mount. Rustward can
continue with a matching pending record and unused provisioning file, or
publish a matching committed database. If neither is available, stop.
Keep the files, check the mount, ownership and storage, and establish what
happened before selecting a fresh directory or restoring a verified backup.
Never add a marker to an existing installation. A copied or older image
with matching identities cannot prove that no later work occurred.

**Accepted future commands.** Under `rustward state`, add read-only `status`
with pending upgrades and blockers, read-only `verify` and offline `upgrade`.
Keep the upgrade opt-out, restore review and dispatch pauses.

## Start and switch

Set `execution.supervisor` to `systemd` (default) or `native`. A change
requires restart. Keep the database, catalogs, state and work roots.
Do not resubmit requests. A switch preserves dispatch and schedule pauses.
First startup, same-supervisor restart and pending reviews pause dispatch.
Check status before resuming. The normal gap policy applies during downtime.

Each run keeps its supervisor from dispatch. If unfinished work needs the
other supervisor, restart under it, recover and review, then retry the switch.
For native recovery keep the original delegation, mount and cgroup namespaces
and boot. A missing group before cleanup confirmation or a changed identity
cannot establish cleanup. Preserve records for offline recovery. Never
substitute a new group or infer remote cleanup from a local reboot.

## Scheduling

[Gravity](../GRAVITY.md#admission-and-scheduling) owns occurrence identity,
pause behavior, and the skip policy. The schedule checkpoint marks the latest
UTC minute covered by evaluation or a schedule gap. Rustward commits each
occurrence decision, any admitted run and the checkpoint together.
A new schedule starts without an individual pause. A global pause still
applies. The preceding interval is unknown. Reactivating an old ID preserves
its checkpoint and resets its individual pause.

On restart or interrupted evaluation, record a gap and skip missed occurrences.
The service detects a backward wall-clock step or a difference of more than
two seconds from monotonic elapsed time. A backward step cannot lower a
checkpoint. Rustward counts missed occurrences only for known intervals of at most
24 hours with continuous configuration at the same schedule revision.

## Interface names

Use the [glossary](../GLOSSARY.md) in descriptions. Existing interfaces keep
these names for compatibility.

| Interface | Meaning |
| --- | --- |
| Task `executable`, `label` | Program and task label |
| Task `cleanup_grace_seconds` | Grace period in seconds |
| Storage `state_directory` | Application-state directory. Its `output/` holds run output separately from service logs. |
| Limits `log_bytes_per_run`, `retained_log_bytes` | Output limit per run and total output limit in bytes |
| Dispatch block `LogCapacity` and metric state `log_capacity` | Insufficient space for the output reservation |
| Rust constant `DEFAULT_LOG_LIMIT` | Default output limit per run in bytes |
| Run record `log_bytes` | Output reservation before completion and retained output size after completion |
| Database `task_revision`, `config_revision` | Task revision and revision of task and schedule definitions |
| Browser operation `run_task_definition` | Read the task snapshot |
| Browser input `choices` | Allowed values for the input |

## Local control

`rustward ctl` reads one JSON request and returns one JSON response with
`ok` or `error`. A failed request exits nonzero. Use the same service name,
effective UID, and network namespace as the service. Both ends check peer
credentials. Names contain 1–64 ASCII letters, digits, hyphens, or underscores.
The request and response limit is 128 KiB. The service limits each socket
read or write phase to 250 ms. The client allows 30 seconds to read its reply.

| Command | Additional fields |
| --- | --- |
| `issue_key`, `service_status`, `pause`, `resume`, `reload`, `shutdown` | None |
| `submit` | `key`, `task_id`, optional `inputs` object |
| `status`, `cancel` | `run_id` |
| `reviews` | Optional `after` run ID. Returns up to ten reviews in run ID order. |
| `acknowledge` | `acknowledgement_id`, exact `review` object, and `note` |
| `schedule_pause`, `schedule_resume` | Optional `schedule_id`. Omit it to pause or resume scheduling globally. |
| `schedule_history` | `schedule_id` and optional cursors `after_due_ms` and `after_gap_id` |

After a lost reply, retry with the original key, task ID and submitted
inputs. Keep omitted defaults out. To run again, use a new key.

Before a planned restart or upgrade, use `pause` and let active runs finish.

Compare the run record with local and external evidence. Record checks,
uncertainty and required action. After completion, send `acknowledge` with
the current evidence. Explain the remaining risk and why dispatch can resume.
Retry with the same ID, evidence and note.

`schedule_history` returns up to 20 occurrence decisions and 20 gaps in order.
Use the last due time and gap ID as cursors. Gap bounds are exclusive
`after_ms` and inclusive `through_ms`. A null start or missed count means
the value is unknown. The [request types](../../src/service/control.rs) own
the command fields.

## Live reload

Send `{"command":"reload"}` through `rustward ctl`. Rustward validates the
complete set at the startup path. On load, validation or activation failure,
the previous configuration stays active. Accepted runs and handled
occurrences remain. New definitions apply to future minutes.
Storage, limits, run resources, retention, telemetry and email changes
require restart. Resource limits apply at dispatch, even to queued runs.

Publish an immutable configuration directory. The loader holds one descriptor
for the service file’s directory and reads internal roots through it.
Keep external roots unchanged during reload. Keep the previous directory
until its readers finish. The loader rejects observed changes. In-place
edits can escape detection.

## Private web access

For a Unix socket, append
`--web /run/rustward/web.sock https://rustward.example 33` to `rustward serve`.
Substitute the path, HTTPS origin and Nginx worker UID. Use a separate UID
for the proxy. Rustward checks the peer UID. The service owns the socket
directory and the proxy needs traversal access. Before removing a stale
socket, confirm that the previous service stopped.

For plain HTTP over TCP, append
`--web-tcp 0.0.0.0:8080 https://rustward.example /run/secrets/rustward-proxy-token`.
Use a numeric address, brackets for IPv6 and a nonzero port. Match the
browser scheme, host and optional port. Nginx terminates TLS for HTTPS.
Share the private backend network only with Nginx. Never publish the port
to the host.

Generate one line with `openssl rand -hex 32`. Mount the regular file in
the Rustward container with the service UID and mode 0400 or 0600.
Store the token in protected Nginx configuration. Replace client values
of `X-Rustward-Proxy-Token` on every route. Rustward rejects missing, wrong
or repeated tokens before routing, including static files and monitoring.
Restart after token changes.

Authenticate all console routes. Apply separate monitoring access rules.
Preserve Host and clear Authorization. Strip `X-Rustward-Monitor` on console
routes and set it to `1` on authenticated monitoring routes. Rustward
checks Host exactly. API requests need the configured Origin and
`X-Rustward-CSRF: 1`. Keep deployment settings in the deployment repository.

The [console rules](../DESIGN.md) cover the interface.
Run `just acceptance-container` for Nginx authentication, backend rejection,
and a real systemd run through each transport. Retain
`fixture/evidence/web.json` and `fixture/evidence/web-tcp.json`.

## Age-based retention

Retention uses 24-hour days. Runs with a known nonnegative UTC completion
time at or before the cutoff can expire. A batch removes up to 32 runs.
After removal or a busy database, retry in one second. With no eligible
runs, wait one minute.

Keep queued and active runs, unresolved reviews and their output, permanent
admission records, schedule decisions and review acknowledgements. Schedule
history loses the link to an expired run. A matching retry returns
`history_removed` and the original run ID.

Remove output and the writable run directory before committing expiry.
Cleanup never follows symlinks or crosses mounts in a run directory.
Unreadable directories, mounts or excessive nesting require administrator
inspection. On storage failure, close admission and dispatch and stop active
local work under [Gravity P06](../GRAVITY.md). After repair and restart,
retention can repeat a successful file removal. If a transaction stops
after file removal, backup refuses incomplete output. Let retention or
output reclamation retry, then stop the service and back up again.

Rustward can free output in completion order before history expires.
Protect output for unresolved reviews. Keep the run queued until its full
reservation fits. Global metadata bounds and monitoring of permanent-record
growth remain open.

## Offline application-state backup and restore

Run these commands as the service account on Linux. Stop the Rustward service
and its local writers before backup. Backup uses the stable maintenance lock
and fails while the service owns the database. The destination must be a new
directory inside a private directory owned by the service account.

```sh
install -d -m 700 /path/to/private-state
rustward state backup /path/to/rustward.toml /path/to/private-state/backup
rustward state restore /path/to/private-state/backup /path/to/private-state/restored
rustward state reviews /path/to/private-state/restored
```

The backup contains a SQLite snapshot, retained run output and a
versioned manifest with the source identity, file sizes and SHA-256 hashes.
Backup checks completed output against retained byte counts and active
output against reservations. Restore checks the manifest, output, SQLite
integrity, records and constraints before it publishes the new directory.
Only same-version restore is supported. Hashes detect accidental damage.
Protect the backup against replacement or changes. Encrypt the stored copy.
A failed publication can leave a private staging directory. Preserve it
for inspection. Check the final target with `state reviews` before retrying
to a fresh target. Never start the service from a staging directory.
Backups also contain submitted inputs. Store them with the
same access controls as live state. Keep definitions, prepared runtime and host
catalogs, and deployment credentials with their existing owners. Provide them
separately on the restored host.

Restore replaces the installation identity, issuer secret and generation.
A known old key still identifies its admission. Unknown old keys fail.
Admission and dispatch stay closed until release.

In the `state reviews` JSON, check `run_id`, `task_id`, the historical
`task_label`, original phase and result. Check `credential_scope` (`task`
or `shared`), `credential_delivery` (`file` or `stdin`) and
`applicable_decisions`. Both credential fields are null without a credential.
Expired runs can lack task details. Recorded decisions show a note, time
and no choices. Keeping shared file delivery still requires access at dispatch.

For a queued “January report” with `stdin`, only `cancel` applies in either
scope. Delivery could have occurred after backup. Request a new run if safe.
Set `run_id` to the full ID from the review.

```sh
dir=/path/to/private-state/restored
rustward state decide "$dir" "$run_id" cancel 'January report checked. Discard the old request.'
rustward state reviews "$dir"
rustward state release "$dir"
```

Keep notes free of secrets. Use `keep` only for safe queued work. For
active work, confirm the original processes are gone before `interrupt`.
This records Interruption. Review external work and acknowledge the review
before resuming dispatch. Release checks every decision against stored
work and checks retained output sizes for interrupted runs. The issuer
generation binds the original review set to the new installation.
If release fails, check pending decisions. Preserve inconsistent state for
investigation. Never edit the database to force release.

Disable the original instance before bringing up restored state. Point the new
configuration at the restored directory with `storage.state_directory`.
Use a fresh root for writable run directories.
Start the service. Dispatch starts paused and requires an explicit resume.
Use the supported restore command for every backup. A raw rollback of a live
database has no restore review or new issuer generation.

Run `just recovery-test` on Linux for the synthetic rehearsal. The Docker
acceptance image build runs the same tests before running the isolated host suite.

## Telemetry

Rustward writes one JSON record per line to standard error. Route it to the
systemd journal. Deployment owns rotation, retention and collection.
Store run output separately.

Records include UTC milliseconds, severity, event, component, available
run, task and schedule IDs and fixed reason codes. Admission, dispatch
intent and completion follow their commits. A launch reply reports the
supervisor response. Only observed Running emits `run_observed_running`.
Keep restore notes in the database. Exclude request keys, submitted inputs,
arguments, run output and raw errors from service logs.

**Program start.** The [monitor](../../src/isolation.rs) waits for the
namespace init process to report a successful program spawn. Both supervisors
check the monitor mark and cgroup through one process directory. Systemd
also requires consistent unit snapshots. A queued start job or a running
launcher cannot establish program start.

If procfs denies access or the evidence is incomplete, the phase stays
**Launching** until Rustward confirms program start or records a result.
A short program can exit between observations without a **Running** event.
Timeout and cancellation still apply. A direct systemd launch without a
launcher uses `Type=exec` to confirm program start.

After five seconds in **Cleaning up**, Rustward logs `cleanup_pending`
with run ID, reason and `elapsed_ms`. Recovered runs set `recovered` to
true and restart timing at recovery. Report a changed reason at least
five seconds after the last report. Repeat unchanged reasons every five
minutes. Run details show the same wait. Codes identify the pending step.
They cannot establish the cause.

| Reason | Pending step |
| --- | --- |
| `preparation` | Finish preparation after a stop request |
| `observation` | Confirm the unit state |
| `unit_exit` | Wait for the main process to exit |
| `unit_stop` | Stop the unit after program exit |
| `local_processes` | Finish stopping local processes |
| `local_cleanup` | Verify local cleanup after the unit ended |
| `unit_release` | Release the unit reference |
| `output_capture` | Finish output capture |
| `output_recovery` | Recover output after restart |

The log worker accepts up to 128 waiting records of at most 4 KiB each. When
the queue is full or the worker cannot write a record, Rustward counts the loss
and continues. Shutdown waits up to 100 ms for a flush acknowledgement. A service
log loss or failed scrape does not trigger the storage failure policy for
state and run output.

### Private monitoring

Enable `[telemetry] metrics = true` and restart Rustward. Configure exact
proxy locations for `/metrics`, `/healthz`, and `/readyz` as described under
[private web access](#private-web-access). Production credentials and routing
belong in the deployment repository.

Metrics use bounded in-memory counters and gauges without per-run labels.
See the [metrics implementation](../../src/telemetry/metrics.rs) for series
names, labels, and histogram bounds. Counters reset on restart. A completion
committed during recovery counts in the recovering process. The tests
exercise the scrape and trace a synthetic run through the service logs.

The service samples the cache and checkout filesystems every 30 seconds.
The following metric names have the prefix `rustward_repository_`.

- `capacity_bytes`, `available_bytes`, `capacity_inodes` and `available_inodes`
  use `storage="cache"` or `storage="checkout"`. A missing or stale sample has
  no value. Do not add the two readings if the paths share a filesystem.
  Check quotas separately.
- `preparation_failures_total` counts failed runs by recorded `stage` and
  `reason`. Look up `repository_failure` on the journal's `run_completed`
  event for the error code and retry evidence.
- `cleanup_total` counts preparation reports by `result`. A shared fetch
  contributes one report. `reclaimed_bytes_total` measures observed increases
  in available space. Other writes and removals can affect this value.

### Health, readiness, and pilot rehearsal

Both probes return JSON with `ok` and `state`, HTTP 200 on success or 503
on failure. Health requires a loop heartbeat within 10 seconds and a healthy
controller. Readiness also requires idle dispatch or ordinary execution
capacity in use. A pause, drain, unresolved review or insufficient output
space blocks readiness. The service can remain healthy.

The pilot alerts on failure, timeout, interruption, schedule gaps and an
unhealthy or unreachable service. Status shows pauses, drains, full capacity
and readiness blocks without alerting on these alone. Interruption can
still alert during review. Process-local measurements can miss events
if Rustward restarts between scrapes.

`just pilot-test` sends synthetic alerts through Prometheus and Alertmanager to
a loopback SMTP sink. The full `just acceptance-container` suite also proves
proxy access and rehearses a systemd restore. It checks that the held state
rejects startup, a second scheduler cannot open the same state database, and
the restored service admits only a new occurrence after explicit resume.
On separate state databases, keep schedule ownership exclusive by stopping the
original before starting the replacement.

Live metrics collection and delivery through the deployment relay require a separate
deployment check in the deployment repository.
