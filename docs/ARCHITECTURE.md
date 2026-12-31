# Rustward architecture

One Rust service runs generic commands for one trusted administrator.
Local control and the embedded Svelte console share admission, dispatch,
cancellation, review and recovery. The service evaluates UTC schedules,
reloads on request and drains active runs on planned shutdown. Vite builds
the console during the Linux build.

Systemd collects structured logs from standard error. The private proxy
exposes read-only metrics, health and readiness from bounded in-process
measurements. [Gravity](GRAVITY.md) owns the accepted constraints.

## Application state

A one-use file authorizes [first use](../README.md#start-and-control-the-service).
The maintenance lock covers preparation through stopping and outstanding
permits. Startup verifies binding, catalog, history and execution records.
Startup and offline upgrade apply pending steps and verify them in one
SQLite transaction. Ordinary opens cannot upgrade. Periodic checks use a
bounded snapshot and recheck output against concurrent retention.

Before removing charged output, Rustward saves which runs and streams it
can remove. It releases charges after durable removal. Startup finishes
proven cleanup before verification and dispatch. Only age-based retention
expires history.

Offline backup includes retained output. Restore verifies both, converts
a private copy, replaces the binding, rotates issuer generation and secret
and closes admission and dispatch. Release verifies decisions against
instructions and evidence in one transaction.

**Accepted future change.** Allow one PostgreSQL database instead of SQLite
on a new installation. Keep output local. A remote outage can interrupt runs.

## Console data

[Console design](DESIGN.md) governs interaction and presentation.
The service filters and sorts runs, tasks and schedules before pagination
and returns the match count. Refresh preserves form inputs. Run numbers
follow admission order. Commands and links use run IDs. Duration and queue
time use UTC and the service clock for active runs. Missing or reversed
times give no duration. Cleanup shows the wait reason and monotonic time.
[Cleanup time since recovery](GLOSSARY.md) excludes prior waits and downtime.

Run details open at the end of standard output. The browser loads the
retained streams before numbering lines and enabling case-insensitive search.
It keeps both streams up to the capture limit and renders nearby pages.
Scrolling up pauses automatic scrolling while polling continues. Return to
the bottom to resume. Wrapped lines keep one number. Enter and Shift+Enter
move between matches.

For failure, timeout and interruption, **Details** shows launch, stop,
cleanup, review and capture evidence. Standard error opens once if the
summary lacks a cause and the run has error output. Polling preserves manual
collapse. Copy uses all retained text. Download uses original bytes from the
latest poll. Both need a loaded, nonempty stream. The console distinguishes
truncation from removal to free space.

## Email alerts

Add this table to `rustward.toml` and restart. Omit it to disable email.
Use a trusted plain SMTP relay without authentication or TLS. Supply a host
name or IP address, optional port (default 25) and two ASCII addresses.

```toml
[email]
relay = "mail.example.org"
port = 25
from = "rustward@example.org"
to = "admin@example.org"
```

Failure, timeout and interruption alerts give the task ID, run number, run ID,
result, UTC completion time and available run duration. With web access, links
open run details and the task’s run history at the configured origin.
Repository failures include stage, reason, error code and cleanup evidence
in email and the journal. Rustward omits inputs, output and raw errors.

Each activation or evaluation sends one summary of up to 20 schedules with
missed occurrences or unknown counts. First installation and zero counts
produce no email.

Email works without metrics or web access. After commit, a worker processes
up to 64 queued messages in memory with one attempt each. Shutdown waits
up to two seconds. A full queue, crash or shutdown timeout can lose alerts.
Queue and delivery errors produce `email_failed` and leave run results intact.

## System diagram

```mermaid
flowchart TB
    Git["Git-managed TOML task definitions"]
    CLI["rustward validate"]
    Config["Versioned configuration validation"]

    Admin["Administrator"]
    Proxy["Private HTTPS proxy<br/>Authentication"]

    subgraph Service["Rustward service"]
        Control["Local control"]
        UI["Web UI and API"]
        Cron["UTC scheduler<br/>Skip missed occurrences"]
        Inputs["Input validation and argument mapping"]
        Queue["Manual admission, bounded queue,<br/>and queued cancellation"]
        Dispatch["Launch, stopping, review,<br/>and controller"]
        Adapter["Selected supervisor"]
        Capture["Bounded per-run output capture"]
    end

    DB[("Local SQLite<br/>Requests, runs, and state")]
    Prepare["External runtime preparation"]
    Runtime["Fixed code and dependencies"]
    Systemd["systemd or delegated cgroup v2"]
    Run["Run processes"]
    Output[("Bounded run output")]

    Git --> CLI --> Config
    Config --> Control
    Config --> Inputs

    Admin --> Proxy --> UI
    Admin --> Control --> Inputs
    UI --> Inputs
    Cron --> Inputs
    Inputs --> Queue --> Dispatch
    Queue <--> DB
    Dispatch <--> DB

    Prepare --> Runtime
    Dispatch --> Adapter --> Systemd --> Run
    Runtime --> Run
    Run --> Capture --> Output
    Output --> UI
    DB --> UI

    classDef implemented fill:#d9ead3,stroke:#38761d,stroke-width:2px
    class CLI,Config,Control,UI,Cron,Inputs,Queue,Dispatch,Adapter,Capture implemented
```

Green marks implemented components. Runtime preparation, proxy, systemd
and tasks run outside the service. The proxy authenticates the administrator.
The Unix listener checks the proxy UID. Only Nginx shares
the private TCP network. The backend checks a proxy token on every route.
Local control requires the service account.

## Definitions and retained state

Git-managed TOML defines service settings, tasks and schedules. Paths
relative to each definition root supply IDs. Rustward validates the set
before activation. SQLite holds requests, run state, execution identity
and reviews. Separate files hold bounded stdout and stderr.

The task view shows the current definition, effective timing, credential
selection, arguments and inputs. See [task controls](../README.md#configure-tasks-and-schedules).
The header controls scheduling and dispatch independently. Schedule
summaries distinguish global and individual pauses.

After applying defaults, Rustward calculates typed revisions. The task
revision covers the task ID and execution instructions, including credential
name, scope and delivery. Labels affect only the revision of task and
schedule definitions. Service settings, including access lists, affect
neither revision. See [configuration ownership](GRAVITY.md#accepted-configuration-ownership-and-identity).

Admission saves immutable shared instructions, both revisions, label,
arguments and prepared runtime in one transaction. Run details show the
snapshot as read-only JSON. History and review keep the original label
and selection even after edits or removal.

## Request identity

Manual admission commits the request key, queued run and selection together.
Comparison uses the task ID and typed inputs before defaults. A known key
identifies its run after task edits or run expiry. Use a new key for a
new execution. The schedule ID and UTC due time identify each occurrence.
See [admission and scheduling](GRAVITY.md#admission-and-scheduling).

## Execution boundary

One dispatch session holds the maintenance lock. Before launch, a transaction
records launch intent for the oldest queued run and reserves its slot and
full output allowance through completion. The controller gets a single-use
launch permit. Intent alone cannot prove program start. Recovery never
repeats a start. Admission and dispatch have separate controls.

Cancel and dispatch use the same SQLite write lock. The first durable stop or
exit determines the result, subject to output verification. A monotonic timeout
starts at dispatch. Tasks default to a one-hour timeout and a 30-second grace
period. Admission fixes both settings. See
[dispatch and recovery tests](../tests/dispatch.rs).

Each dispatch records the supervisor required for recovery. Systemd uses
transient units. Native reserves a delegated cgroup and records its identity
before spawn. The child joins before it checks its parent. Both supervisors
limit memory, processes and CPU. **Running** requires the monitor’s program
start mark after spawn and matching cgroup membership. Short runs can reach
Cleaning up between observations. Uncertain cleanup blocks release.

Dispatch and the emergency worker share stop states. The first stop request
starts the grace period. If systemd accepts the request, Rustward waits for
the unit to end. At the deadline it forces remaining processes to stop.
With `RemainAfterExit`, an `active (exited)` unit with an empty or absent
cgroup still needs `StopUnit`. Retry delays grow from 100 ms to 5 s without
delaying escalation. Cleanup requires evidence that the unit ended and all
local processes stopped. Rustward records cleanup before releasing the unit
reference.

A storage failure closes admission and the controller for the process lifetime.
The emergency worker stops runs and enforces the grace period independently
of database writes and capture synchronization. Output handling must finish
before completion. Both streams share one limit. Draining continues after
truncation.
Recovery can preserve bytes without earlier observed counts. Recovered output
cannot establish success. See [controller](../src/controller/mod.rs) and
[capture tests](../tests/capture.rs).

Linux supports x86-64 and ARM64. macOS builds the validator and shared
admission, scheduling and configuration tests without the service.

## Prepared runtimes

External preparation publishes immutable code and dependencies. The service
verifies the selected runtime and pinned host dependencies before launch.
Each run uses the selected program and working directory. It gets
a writable run directory (`runtime::WorkDirectory`) outside the prepared runtime.
The execution account cannot bypass runtime protection. See [P03](GRAVITY.md#p03-prepare-fixed-runtimes-outside-execution).

Use separate accounts for preparation, service and workloads. The service
owns private roots and uses the same UID for decryption and its optional
systemd user manager. At boot, provision a service-owned user namespace
mapping only the non-login workload UID and matching GID to themselves.
Bind it at `/run/rustward/workload`. Put the numeric UID in `workload-id`
beside it. Protect both as root. Require Landlock ABI 6, ACLs and per-run
mount, IPC and PID namespaces. Allow writes to the run directory, private
`/tmp` and `/dev/shm`, and `/dev/null`. Native needs a service leaf below
a delegated parent with cpu, memory and pids enabled.

The [launcher](../src/launcher.rs) sets a clean environment and direct
arguments. The optional `[credential]` table requires `name` and `delivery`.
The default scope `task` selects a file per task. Scope `shared` selects
one encrypted file per name under `.shared`, outside the task ID namespace.
Dispatch uses the current value. For shared scope it checks the admitted
task ID against the active access list, even after restore. Missing grants
block preparation. Never switch scope. Dispatched runs keep their grant.

Both modes require a pinned runtime `bin/systemd-creds`, its dependencies,
and noninteractive user-scoped decryption through `systemd-creds.socket`.
For `delivery = "file"`,
the pinned client decrypts into private volatile storage. Native uses
`/run/rustward/credentials` on tmpfs (service-owned, 0700). For `delivery = "stdin"`,
launch intent consumes authorization before decryption. Only a successful,
bounded response reaches stdin. Restore cannot prove an old grant unused.
Require a new run. Trusted programs can disclose received values.

## Shared Python environments

A task can set `python_environment` to a lowercase name of up to 64 characters,
starting with a letter and using only letters, digits, and hyphens. Set
`executable` to a filename in that environment's `bin` directory. The same
argument and input rules apply. Use the usual prepared-runtime working
directory or a repository checkout. A task without `python_environment`
continues to use an absolute executable path in its admitted runtime.

Provision `python-environments` beside the runtime catalog. Give the runtime
preparation account ownership and use the same path and permission rules as the
runtime catalog. Use only letters, digits, spaces, periods, underscores, and
hyphens in catalog path components so console script wrappers can use the path.
Run the commands as the preparation account. Use the execution UID from
`rustward serve`. Supply an absolute path to administrator-managed Linux
CPython with the venv module and bundled pip 22.3 or later. Use the same host
manifest ID as the admitted runtime. Pin the Python installation's host
dependencies, including its standard library, shared libraries, and any
launcher or interpreter needed by installed scripts. Use a pinned
`rustward-exec` that supports shared Python environments.
[Pip interpreter selection](https://pip.pypa.io/en/stable/topics/python-option/)

```sh
catalog=/srv/rustward/python-environments
version=$(rustward python-environment prepare "$catalog" "$execution_uid" \
  operations "$host_id" /usr/bin/python3 requirements.txt ./wheels)
rustward python-environment inspect "$catalog" "$execution_uid" operations
rustward python-environment activate "$catalog" "$execution_uid" operations "$version"
```

Use a UTF-8 requirements file with exact `name==version` pins and at least
one `--hash=sha256:<digest>` per requirement. Include transitive dependencies
and compatible local wheels for the runner platform and Python version.
Comments and backslash continuations are allowed. Rustward rejects directives,
direct references and unpinned entries.

Preparation uses bundled pip in a temporary installer environment without
an index, cache or task credentials. Pip checks hashes and dependencies.
Only locked wheels enter the target at its final path so scripts retain
their interpreter paths. Rustward checks files, permissions and the manifest
before publication. Inspect lists ready versions and the active version.
Interrupted preparation can leave an unpublished directory.

Activate verifies a ready version and replaces the active pointer atomically.
To roll back, activate a retained version. Keep all published versions at
their original paths and back up the catalog with the external runtimes.

Admission records the environment name and executable filename. Dispatch
reads the active pointer once per run, records the version with launch
intent and checks the host manifest ID against the admitted runtime.
Missing, changed or unlisted executables prevent launch. The selected version
sets `VIRTUAL_ENV` and puts its `bin` first on `PATH`. The credential helper
comes from the admitted runtime. Activation applies to future dispatches,
including queued runs. A restart preserves recorded selections.

## Repository preparation

Admission records the policy digest from the service source map alongside the
task snapshot. Dispatch fetches the admitted branch. Each service groups
waiting runs for a source policy and branch before sending a preparation
request. A separate preparation account locks the bare repository per policy,
fetches Git objects, and publishes verified trees by atomic rename. Each tree
manifest includes a file that binds the source policy and commit to the tree
contents. Before the supervisor call, the controller checks the checkout,
selected directory, prepared executable and host dependencies, and records the
commit and manifest digest in SQLite. Recovery uses the existing launch
intent. [Dispatch](../src/dispatch/mod.rs) and [preparation](../src/repository/mod.rs)

The deployment owner provisions `task-repositories/` beside the runtime
catalog. Set its owner to the separate non-root preparation UID, its group
to the dedicated execution group, and its mode to 0750. This restricts
checkout reads to those accounts. Give its `checkouts/` catalog the same
owner and mode 0755. Their ancestors must meet the protected catalog
rules. Use 0700 preparation-owned `cache/`, `sources/` and `credentials/`.
Give cache and checkout storage an enforced disk quota separate from state and
run output. Allow the preparer to read its source files, SSH key and known_hosts.
Install Git and OpenSSH at their system paths. A policy filename is its SHA-256.
Its UTF-8 TOML contains a single SSH URL and credential filenames, for example:

```toml
url = "ssh://git@git.example.invalid/operations/playbooks.git"
identity = "deploy-key"
known_hosts = "git-hosts"
```

Use a read-only deploy key (0600) and provision verified host keys. Keep policy
files immutable while queued runs reference them. Removing a policy revokes
its use. Key and host-key rotations use deployment-managed credential files.
Git runs with batch authentication, strict host checks and a clean environment.

A socket supervisor accepts connections on `<root>/prepare.sock` (0600,
service UID). Pass each connected socket as stdin to
`rustward repository-prepare <root> <execution-uid>` under the preparation
UID. Limit connections and resources, prevent privilege gain and stop
descendants. Systemd can use `Accept=yes` and `StandardInput=socket`.
The preparer checks peer identity and stops work on disconnect, cancellation
or the five-minute deadline. The run timeout includes preparation.

Use one service database per checkout catalog. Upgrade the service and
preparer together. Under the catalog lock, the preparer requests the pending
and saved manifest references from the service. It holds the lock until the
service protects the selection for all waiting readers. Each permit keeps
that protection through verification and the SQLite write. Incomplete runs
and unresolved reviews keep their saved references across a restart.
The preparer has no database access.

In `[limits]`, `checkout_cleanup_start_percent` defaults to 80 and
`checkout_cleanup_stop_percent` to 65. Set 0 ≤ stop < start ≤ 100.
When block or inode use reaches the start threshold, the preparer removes
eligible verified trees in order of last unprotected use until both reach
the stop target or candidates run out. Skip cleanup if references are
unavailable or exceed 4096 distinct manifests. After checkout space or quota
exhaustion, retry publication once if cleanup removed a tree. Cache errors
do not trigger checkout removal. Keep the enforced quotas.

For offline maintenance stop both services and the socket. Inspect
`rustward state repository-references <state-database>` before removing
abandoned staging or retired directories. Keep referenced policies and
protected checkouts. Back up source policies and prepared runtimes. The
source repository owner retains Git history and rollback copies.

## Administrator review and acknowledgement

Local cleanup and the run result describe local execution. An uncertain
external outcome blocks new starts. After local completion, an administrator
can acknowledge one run against its current evidence. Acknowledgement records
the checks, remaining uncertainty, and reason to resume. The run result and
other gates retain their original effect. The service commits the note and the
release of that run’s review block together. Retrying the same acknowledgement
ID with the same evidence and note returns the original record. See [P02](GRAVITY.md#p02-preserve-accepted-work-and-stop-on-uncertainty).
