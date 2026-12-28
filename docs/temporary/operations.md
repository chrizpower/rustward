# Operational contracts

The service implements scheduling, explicit reload, age-based retention,
offline backup and restore, and telemetry. The [README](../../README.md#start-and-control-the-service)
shows how to start and control the service. Keep this working reference until
maintained administrator instructions and the deployment checks cover these contracts.

## Start and switch

Set the supervisor in the service configuration. Omission selects systemd.

```toml
[execution]
supervisor = "native"
```

Use `supervisor = "systemd"` to select the user manager. Reject a change on
reload. Restart against the same database, catalogs, state and work roots.
Do not resubmit requests. A switch preserves dispatch and schedule pauses.
First startup, same-supervisor restart and pending reviews pause dispatch.
Check status before resuming. The normal gap policy applies during downtime.
If unfinished work belongs to another supervisor, restart with the recorded
owner, recover and review, then retry. Use the same sequence to switch back.
The supervisor recorded at dispatch never changes.

For native recovery keep the original delegation, mount and cgroup namespaces
and boot. A missing group before cleanup confirmation or a changed identity
cannot establish cleanup. Do not substitute a new group or delete records.
Preserve evidence for offline recovery. Never infer remote cleanup from a
local reboot. Schema 14 reads earlier launch records as systemd. Changing the
supervisor does not downgrade the schema.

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
| Storage `log_directory` | Root for run output, separate from service logs |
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

If a submission reply is lost, retry submission with the same manual request
key, task ID and submitted inputs. Leave omitted inputs out, even when you know
their defaults. To run again, use a new key.

For planned maintenance, pause dispatch with `pause`. Wait for active runs
to complete before you restart or upgrade Rustward.

To review external work, compare the run record with local and external
evidence. Record your checks, any uncertainty and the action needed. After
completion, use `acknowledge` with the current evidence and a note that
explains the remaining risk and why dispatch can resume. If the reply is
lost, reuse the same ID, exact evidence and note.

`schedule_history` returns up to 20 occurrence decisions and 20 gaps in order.
Use the last due time and gap ID as cursors. Gap bounds are exclusive
`after_ms` and inclusive `through_ms`. A null start or missed count means
the value is unknown. The [request types](../../src/service/control.rs) own
the command fields.

## Live reload

Send `{"command":"reload"}` through `rustward ctl`. The service reads the same
configuration path it used at startup and validates the entire candidate.
Storage, limit, run resource, retention, telemetry, and email changes require a
restart. Resource limit changes apply at dispatch, including to already queued
runs. The service keeps the previous configuration if loading, validation,
or activation fails.
Accepted runs and handled occurrences are retained. Activation applies the new
definitions to future minutes.

Publish a complete immutable configuration directory at the configured path.
The loader holds one directory descriptor for the service file and definition
roots that live within that directory. Keep externally located definition roots
unchanged throughout a reload. Keep the previous directory available until any
reload that opened it has finished. The reader rejects observed changes but
does not provide a filesystem snapshot of in-place edits.

## Private web access

Append `--web /run/rustward/web.sock https://rustward.example 33` to
`rustward serve` to enable the console. Replace the path, HTTPS origin and
UID with the deployment values. Use a separate UID for the authenticating
Nginx worker. Give the service ownership of the socket directory and allow
the proxy to traverse it. Remove an old socket after a crash only after
confirming the previous service has stopped.

For a plain HTTP TCP backend, append
`--web-tcp 0.0.0.0:8080 https://rustward.example /run/secrets/rustward-proxy-token`.
Use a numeric address and a nonzero port. Put IPv6 addresses in brackets.
Set the public origin to the scheme, host, and optional port the browser uses.
The TCP backend supports public HTTP and HTTPS origins. Nginx terminates TLS
when the public origin uses HTTPS. Keep the backend on a private network shared
only with Nginx and do not publish its port to the host.

Generate a token with `openssl rand -hex 32`. Store it as one line in a regular
file owned by the Rustward service UID with mode 0400 or 0600. Mount that file
into the Rustward container. Store the same value in protected Nginx configuration
and set `X-Rustward-Proxy-Token` on every proxied route. Nginx must replace any
client value for that header. Rustward rejects missing, incorrect, and repeated
tokens before routing TCP requests, including requests for static files and
monitoring. Restart Rustward when the token changes.

Nginx must authenticate every console route and use separate monitoring access
rules. Preserve the browser's Host header and clear the Authorization header
before forwarding. Strip `X-Rustward-Monitor` on console routes and set it to
`1` on authenticated monitoring routes. Rustward checks the exact Host header
and requires the configured Origin and `X-Rustward-CSRF: 1` for API requests.
The Unix mode verifies the peer UID. Deployment configuration stays in the
deployment repository.

The [console rules](../DESIGN.md) cover the interface.
Run `just acceptance-container` for Nginx authentication, backend rejection,
and a real systemd run through each transport. Retain
`fixture/evidence/web.json` and `fixture/evidence/web-tcp.json`.

## Age-based retention

The service uses the recorded UTC completion time and the configured number of
24-hour days. An eligible run expires at the cutoff or earlier. Unknown or
negative completion times remain in history. A batch removes up to 32 runs.
The service checks again after one second if it removed history or the database
was busy, and after one minute if there was no eligible history.

Queued runs, active runs, unresolved reviews and their output, and permanent
admission records are preserved. Schedule occurrence decisions and review
acknowledgements also remain. An expired run no longer has a link in schedule
history. If you retry the same submission after history expires, Rustward returns
`history_removed` with the original run ID. Rustward removes the run output
and writable run directory before it commits the history change.
Cleanup does not follow symbolic links or cross mounts
inside a writable run directory. An unreadable directory, mount, or excessive
nesting stops cleanup for administrator inspection. A storage failure
closes admission and dispatch and stops active local work under
[Gravity P06](../GRAVITY.md). After repair and restart, retention can retry a
file removal that already succeeded.

To make room for the next output reservation, Rustward can remove eligible
output before history expires. It removes output in completion order and
protects output for unresolved reviews. If the total output limit still
prevents a full reservation, the run stays queued. Global metadata bounds
and monitoring of permanent-record growth remain open.

## Offline application-state backup and restore

Run these commands as the service account on Linux. Stop the Rustward service
and its local writers before backup. Backup uses the database's dispatch lock
and fails while the service owns the database. The destination must be a new
directory inside a private directory owned by the service account.

```sh
install -d -m 700 /path/to/private-state
rustward state backup /path/to/rustward.toml /path/to/private-state/backup
rustward state restore /path/to/private-state/backup /path/to/private-state/restored
rustward state reviews /path/to/private-state/restored
```

The backup contains a SQLite snapshot, retained run output and a
manifest of file sizes and SHA-256 hashes. Backup detects incomplete retained
output with a known nonzero size for unresolved completed reviews. Restore
checks the manifest and SQLite integrity before it publishes the new directory.
Backups also contain submitted inputs. Store them with the
same access controls as live state. Keep definitions, prepared runtime and host
catalogs, and deployment credentials with their existing owners. Provide them
separately on the restored host.

An issuer generation identifies manual request keys issued between restores.
Restart preserves it. Restore starts a new generation and closes admission
and dispatch before publishing the new database. A known old key still
identifies its previous admission. Rustward rejects unknown old keys.
The service can open the restored database only after explicit release.
It cannot adopt an old local process.
For each run listed by `state reviews`, record one decision and a short note
without credentials or sensitive output:

```sh
rustward state decide /path/to/private-state/restored RUN_ID cancel 'Checked the external effects and discarded the queued run'
rustward state release /path/to/private-state/restored
```

Use `cancel` for queued runs that must be discarded. Use `keep` only after
checking that the queued run can execute safely. A backup can predate a
one-time delivery. Rustward refuses `keep` for these queued runs. Cancel each
one and request a new run after review. Rotation cannot renew authorization.
For an active run, use
`interrupt` only after confirming that its original local processes are gone.
This records Interruption. Review external work and acknowledge the review
before you resume dispatch.

Disable the original instance before bringing up restored state. Point the new
configuration at the restored `state.db` and `logs`. Use a fresh root for writable run directories.
Start the service. Dispatch starts paused and requires an explicit resume.
Use the supported restore command for every backup. A raw rollback of a live
database has no restore review or new issuer generation.

Run `just recovery-test` on Linux for the synthetic rehearsal. The Docker
acceptance image build runs the same tests before running the isolated host suite.

## Telemetry

Rustward writes one JSON record per line to standard error. For the systemd
service, route standard error to the journal. Deployment owns journal rotation,
retention, and collection. Rustward stores run output separately.

Records carry the UTC timestamp in milliseconds, severity, event, and component.
Run, task, and schedule IDs are included where available. Reasons use fixed
codes. A committed dispatch is a launch intent. A launch reply records what
the supervisor reported. Only an observed running transition emits
`run_observed_running`. Admission and completion records follow their database
commits. A restore note remains in the state database. Manual request keys, submitted
inputs, command arguments, run output, and raw error text are excluded from
structured service records.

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

If a run is still in **Cleaning up** after five seconds, Rustward logs
`cleanup_pending` with the run ID, reason code, and elapsed cleanup time in
milliseconds (`elapsed_ms`). The `recovered` field is true for a run found
during recovery. For these runs the timer starts again at recovery.
Rustward reports the current reason if it differs from the
last report for that run and at least five seconds have passed. If the reason
stays the same, Rustward sends a reminder every five minutes.

The console shows the same wait in run details. The codes identify the
current step. They do not prove why a step has stalled.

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

Both probe routes return JSON with `ok` and `state`. A passing probe returns
HTTP 200. A failing probe returns HTTP 503. Health requires a service-loop
heartbeat within 10 seconds and a healthy controller. A paused, draining, or
review-blocked service can still be healthy. Readiness requires health and an
idle dispatch state or ordinary execution capacity in use. A pause, drain,
unresolved review, or insufficient space for output makes readiness fail.

The pilot alerts when a run fails, times out, or ends in interruption, when a
schedule gap is recorded, and when Rustward becomes unhealthy or unreachable.
A pause, drain, full execution capacity, or readiness block alone is displayed
in service status. A run interruption can still alert while dispatch waits
for review. Alert rules use process-local measurements. An event followed by
a restart between scrapes can be missed.

`just pilot-test` sends synthetic alerts through Prometheus and Alertmanager to
a loopback SMTP sink. The full `just acceptance-container` suite also proves
proxy access and rehearses a systemd restore. It checks that the held state
rejects startup, a second scheduler cannot open the same state database, and
the restored service admits only a new occurrence after explicit resume.
On separate state databases, keep schedule ownership exclusive by stopping the
original before starting the replacement.

Live metrics collection and delivery through the deployment relay require a separate
deployment check in the deployment repository.
