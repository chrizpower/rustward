# Rustward architecture

One local Rust service runs generic commands for one trusted administrator.
Local control and the embedded Svelte console share admission, dispatch,
cancellation, review and recovery. The service evaluates UTC schedules,
reloads configuration on request and drains active runs on planned shutdown.
Vite builds the console during the Linux build.

The service expires completed runs, logs and writable directories in bounded
batches. Offline backup includes SQLite and retained output. Restore creates
a new state directory. The administrator must review unfinished runs and
release the restored state before execution.

Systemd collects structured service logs from standard error. The private
proxy exposes read-only metrics, health and readiness from bounded in-process
measurements. [Gravity](GRAVITY.md) owns the accepted constraints.

## Console data

The [console design rules](DESIGN.md) govern interaction and presentation.
Lists, schedule details and output refresh without clearing form inputs.
The run number is the admission sequence. Commands and links use the run ID.
Duration and queue time use UTC timestamps and the service clock for active
runs. Missing or reversed timestamps give no duration.

Run details open at the end of standard output. The browser loads earlier
pages before numbering lines and enabling case-insensitive search. It retains
both streams up to the capture limit and renders nearby pages. Scrolling up
pauses automatic scrolling while polling continues. Return to the bottom to
resume. Wrapped lines keep one number. Enter and Shift+Enter move between matches.

Failure, timeout and interruption show a summary above the output. Details
shows the recorded launch, stop, cleanup, review and capture evidence. Old
records can lack a cause. Standard error opens once if such a run has error
output. Polling preserves a manual collapse. Copy uses all retained text and Download uses the
original bytes from the latest poll. Both require a loaded, nonempty stream.
The console reports truncation and reclamation.

## Email alerts

To enable email, add this table to `rustward.toml` and restart the service.
Use a trusted relay that accepts plain SMTP without authentication or TLS.
Specify a host name or IP address, an optional port (default 25), and one
ASCII address each for sender and recipient. Omit the table to disable email.

```toml
[email]
relay = "mail.example.org"
port = 25
from = "rustward@example.org"
to = "admin@example.org"
```

After a run completes with failure, timeout, or interruption, Rustward sends
the task ID, run ID, and result. Repository failures include the recorded
stage, reason, error code and cleanup evidence in the email and journal.
Rustward omits inputs, output and raw errors. Each schedule
activation or evaluation sends one summary if any schedule missed occurrences
or the count is unknown. The summary lists up to 20 schedules. First installation
and gaps with zero missed occurrences produce no email.

Delivery works independently of metrics and the web console. After the database
commit, the service queues mail for a separate worker. The queue holds 64
messages in memory. The worker makes one delivery attempt per message.
Rustward logs `email_failed` for queue or delivery errors. The run result
stands. Shutdown waits up to two seconds for pending mail. A full queue,
a crash, or a shutdown timeout can cause lost alerts.

## System diagram

```mermaid
flowchart TB
    Git["Git-managed TOML task definitions"]
    CLI["rustward validate<br/>Implemented"]
    Config["Versioned configuration validation<br/>Implemented"]

    Admin["Administrator"]
    Proxy["Private HTTPS proxy<br/>Authentication"]

    subgraph Service["Rustward service"]
        Control["Local control"]
        UI["Web UI and API"]
        Cron["UTC scheduler<br/>Skip missed occurrences"]
        Inputs["Input validation and argument mapping<br/>Implemented library"]
        Queue["Manual admission, bounded queue,<br/>and queued cancellation<br/>Implemented library"]
        Dispatch["Launch, stopping, review,<br/>and controller<br/>Implemented"]
        Adapter["Supervision interface and systemd adapter<br/>Implemented library"]
        Capture["Bounded per-run output capture<br/>Implemented library"]
    end

    DB[("Local SQLite<br/>Requests, runs, and state")]
    Prepare["External runtime preparation"]
    Runtime["Fixed code and dependencies"]
    Systemd["systemd task supervision"]
    Task["Run processes"]
    Logs[("Bounded stdout and stderr logs")]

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
    Dispatch --> Adapter --> Systemd --> Task
    Runtime --> Task
    Task --> Capture --> Logs
    Logs --> UI
    DB --> UI

    classDef implemented fill:#d9ead3,stroke:#38761d,stroke-width:2px
    class CLI,Config,Control,UI,Cron,Inputs,Queue,Dispatch,Adapter,Capture implemented
```

Green marks implemented components. Runtime preparation, the proxy, systemd
and task processes run outside the service. The proxy authenticates the
administrator. The Unix listener checks its UID. The TCP listener requires a
proxy token on every request and a private network shared only with the proxy.
Local control requires the service account.

## Definitions and retained state

Git-managed TOML owns service settings and task and schedule definitions. The
path relative to its definition root supplies each task or schedule ID. The
service validates the complete set before activation. SQLite owns admitted
requests, run state, execution identity, and review. The service uses a
separate file store for bounded stdout and stderr.

The task view shows the current validated definition, effective timing,
credential name, ordered arguments and input schema. Submission and
cancellation follow the [task controls](../README.md#configure-tasks-and-schedules).
The header controls scheduling and dispatch independently. Schedule summaries
distinguish global and individual pauses.

An admitted run fixes its task definition, generated arguments, and prepared
runtime. Run details shows the stored task definition as read-only JSON.
Definition changes affect future admissions. Normalize definitions
before computing revisions. Schema defaults participate in the revision, and
formatting does not. Preserve stored revision meanings across changes.
See [configuration ownership](GRAVITY.md#accepted-configuration-ownership-and-identity).

## Request identity

Manual admission commits the request key, queued run, and immutable selection
together before returning success. Request comparison uses the task ID and
typed values supplied before defaults. An admitted key can identify the
original run even after the task changes or its run history expires. A fresh
execution uses a fresh key. Each scheduled occurrence uses the schedule ID
and UTC due time as its identity. See [admission and scheduling](GRAVITY.md#admission-and-scheduling).

## Execution boundary

The controller durably records launch intent before it calls the supervisor.
It reserves an execution slot and log capacity through launch, execution, and
cleanup. Admission and dispatch remain separate controls. Recovery does not
repeat a start for an unfinished dispatched run.

One dispatch session owns the database through an exclusive lock. The oldest
queued run can start only after a transaction commits the intent and full log
reservation. That transaction yields a permit the session can use once.
Cancel and dispatch decisions use the same SQLite write lock. The first
durable stop or exit decision determines the result, subject to output
verification. The timeout runs from dispatch, including launch, on a monotonic
clock. New runs retain the selected timeout and cleanup grace. Legacy
snapshots without timing fields keep no timeout and a 30-second cleanup grace.
See the [dispatch and recovery tests](../tests/dispatch.rs).

The systemd adapter uses one transient service and cgroup per run. Release
requires evidence that the unit ended and its local processes are gone.
The service can set a memory limit, task count limit, and CPU quota on each
transient unit.
The adapter binds observations to the systemd invocation ID and cgroup path.
After a recorded exit, it can recover a removed cgroup path from the unit's
slice and name. It compares fresh unit snapshots around a cgroup read. If the
identity changes or the evidence stays inconsistent, cleanup remains uncertain.
With `RemainAfterExit`, a successful program can leave its unit active.
When the unit is `active (exited)` and the cgroup is empty or absent,
Rustward requests `StopUnit` even after the cleanup grace period.
`KillUnit` alone cannot deactivate a unit with no processes.
The controller records cleanup before releasing the unit reference.
Output handling must finish before the service records completion. A storage
fault initiates local stopping without a successful database write.
See [Gravity](GRAVITY.md#rules).

The controller and admission store share one irreversible storage-failure
gate for the service process. The emergency worker can request a graceful
stop and then a forced stop after the retained grace. It works independently of
database writes and capture synchronization. Both output streams share the
run's retained-byte limit. The service drains both streams after truncation.
Recovery can preserve usable bytes while the historical observed counts
remain unknown. Recovered output cannot establish success.
See the [controller](../src/controller/mod.rs) and [capture tests](../tests/capture.rs).

The Linux service and acceptance suite build for x86-64 and ARM64. On macOS,
the configuration validator and shared admission, scheduling, and
configuration tests build without the Linux service.

## Prepared runtimes

External preparation publishes immutable code and dependencies. The service
verifies the selected runtime and pinned host dependencies before launch.
Tasks normally use their admitted executable and working directory. Each run gets
a writable run directory (`runtime::WorkDirectory`) outside the prepared runtime.
The execution account
holds no privileges that bypass runtime protection. See [P03](GRAVITY.md#p03-prepare-fixed-runtimes-outside-execution).

The service, private roots, and authenticated systemd user manager use the
same non-root UID. A restart uses that same account and user manager to inspect
retained units. Preparation uses a different UID. The service uses separate
runtime, host, work, and log roots with no path overlap. The controller checks
the runtime and host manifest before preparation and again before launch.
`rustward-exec` replaces the inherited environment with the controlled
runtime path, writable run directory, locale, and time zone. It passes the
admitted argument vector directly to the task. See the
[launch profile](../src/supervision/profile.rs) and [launcher](../src/launcher.rs).

A task may declare one named credential file. The admitted definition fixes
the reference. At startup the launcher runs a pinned `systemd-creds` client
inside the transient unit. The system credential service decrypts the file
from the administrator-controlled directory for that task. Decrypted bytes
go directly to a private file in the unit's volatile runtime directory.
The launcher supplies its path to the workload. Systemd removes the directory
on stop and Rustward checks its absence before confirming cleanup. A restored queue resolves its references after restore review.
Runs share one UID. A task can read a credential accessible to that UID or
disclose a value it receives. Host encryption and TPM binding protect the
stored credential. A privileged process on the running host can capture the
decrypted value. See [task configuration](../README.md#configure-tasks-and-schedules).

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
logs. Allow the preparer to read its source files, SSH key and known_hosts.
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

Use a systemd system socket with `ListenStream=<root>/prepare.sock`,
`Accept=yes`, `SocketUser=<execution-user>`, `SocketMode=0600`, and a finite
`MaxConnections`. Its matching service template takes `StandardInput=socket`,
`StandardOutput=journal`, `StandardError=journal`, `User=<preparation-user>`, and
`ExecStart=/absolute/path/rustward repository-prepare <root> <execution-uid>`.
Use `KillMode=control-group`, `NoNewPrivileges=yes`, and finite resource limits
for the unit. Diagnostics go to the journal. The preparer checks the Unix peer
UID. It stops its worker when the client disconnects, cancels, or reaches the
five-minute preparation deadline. The run timeout includes preparation.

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
