# Rustward architecture

Rustward runs generic commands for one trusted administrator. The local service
implements manual admission, recovery, dispatch, stopping, review, and planned
drain. It also evaluates UTC schedules and supports explicit configuration
reload. The private web console uses the same admission and execution controls.
Vite builds the Svelte console during the Linux Rust build. The Rust service
embeds and serves these assets in the same process. See the
[console design rules](DESIGN.md) for presentation and interaction. The console
refreshes lists, schedule details, and run output automatically. Open task forms
keep their input values. The console shows timestamps in the browser’s local
time zone. Hover over a timestamp to see UTC. Cron expressions use UTC.
The console displays the admission sequence as the run number. Links and
commands still use the full run ID. Duration and queue time use the recorded
UTC timestamps and the service clock for active runs. Missing timestamps or
a clock change that reverses an interval give no duration for that interval.

Run details open at the end of standard output. Earlier text loads in the
background before line numbers and search appear. Scrolling up pauses
automatic scrolling. Polling continues. Scroll to the bottom or select
**Jump to latest** to resume. The browser keeps both streams up to the
capture limit and renders only nearby pages.
Wrapped lines keep one number. **Find in output** ignores case. Enter and
Shift+Enter select the next and previous matches. **Standard error** starts
collapsed and shows its line count. Standard error alone does not mean failure.
**Copy** puts all retained text on the clipboard. **Download** saves the
original bytes. Both use the latest poll and require a loaded, nonempty
stream. The console indicates truncation and reclamation.

The service expires eligible completed runs, their logs, and their writable
run directories in bounded batches.
Offline state commands preserve SQLite and retained output in a checked backup.
Restore creates a new state directory and keeps the service closed until the
operator reviews its unfinished runs and releases the restored state.

The service emits structured service logs to standard error for collection by
systemd. The private proxy serves read-only metrics, health, and readiness
from bounded in-process measurements.
[Gravity](GRAVITY.md) owns the accepted constraints and principles.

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
the task ID, run ID, and result. It omits inputs and output. Each schedule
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
        Cron["UTC scheduler<br/>Skip missed runs"]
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

Green marks implemented components. The proxy, systemd, task processes, and
runtime preparation operate outside the service. The proxy provides private
browser access and authenticates the administrator. The Unix listener checks
the proxy UID. The production TCP listener requires the proxy token on every
request and belongs on a private network shared with the proxy. The local
control interface uses the service account. Both paths use the same execution core.

## Definitions and retained state

Git-managed TOML owns service settings and task and schedule definitions. The
path relative to its definition root supplies each task or schedule ID. The
service validates the complete set before activation. SQLite owns admitted
requests, run state, execution identity, and review. The service uses a
separate file store for bounded stdout and stderr.

The task definition view reads the validated definition currently loaded by the
service. It shows the effective timing values and the configured credential
file name. Its arguments are the ordered literals and input references in the
definition. The same page shows the task submission form. The Tasks overview
submits tasks without inputs directly. It opens a form for all other tasks,
including those with optional inputs. It lists queued and active runs for
cancellation. Schedule summaries separate the global pause from individual
pauses. The header controls scheduling and dispatch independently.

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
separate writable data outside the prepared runtime. The execution account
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

Prepare accepts a UTF-8 requirements file with exact `name==version` pins and
one or more `--hash=sha256:<digest>` options per requirement. Use a lock for
the runner's platform and Python version. Include all direct and transitive
dependencies. The file supports comments and backslash continuations.
Provide compatible wheel files in a local directory. Preparation uses the
bundled pip in a temporary installer environment. The target receives only
the locked wheels. Pip checks hashes and installed dependencies. Rustward
rejects requirement directives, direct references, and unpinned entries.
Preparation uses no package index, cache, or task credentials. Keep the lock
in Git if desired and supply it explicitly to prepare. Git dispatch never
installs packages.

Prepare creates a fresh version at its final absolute path so installed
console scripts keep their interpreter paths. Rustward verifies its files,
permissions, and manifest before publishing it as ready. Inspect lists ready
versions and the active version. Activate verifies the selected version and
atomically replaces the active version pointer. Use the same command with a
retained version ID to roll back. Rustward keeps all published versions. Keep
them at their original paths for active runs, rollback, and restore. Store the
catalog alongside other external runtime data when backing up the executor.
An interrupted preparation can leave an unpublished directory. Only ready
versions can be activated.

Admission keeps the environment name and executable filename. Dispatch reads
the active version once, records the version ID with the launch intent, and
verifies that version against the admitted runtime's host manifest ID. Missing,
changed, or unlisted executables fail before launch. Each run uses its selected
directory in `VIRTUAL_ENV` and puts its `bin` directory before the admitted
runtime's `bin` on `PATH`. The normal per-run credential helper still comes
from the admitted runtime. Activation affects later dispatches, including
admitted runs still in the queue. A restart reads the active pointer again
for new dispatches and retains existing run evidence.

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

Only retire checkouts offline with the service and preparer stopped. List
policy and manifest digests needed by queued runs, active runs and unresolved reviews with
`rustward state repository-references <state-database>`. Also retain trees and
policies needed by backups and rollback selections. Back up these external
catalogs alongside the prepared runtime catalogs. Cache rebuilding cannot
recover a remote commit removed by a force-push.

## Administrator review and acknowledgement

Local cleanup and the run result describe local execution. An uncertain
external outcome blocks new starts. After local completion, an administrator
can acknowledge one run against its current evidence. Acknowledgement records
the checks, remaining uncertainty, and reason to resume. The run result and
other gates retain their original effect. The service commits the note and the
release of that run’s review block together. Retrying the same acknowledgement
ID with the same evidence and note returns the original record. See [P02](GRAVITY.md#p02-preserve-accepted-work-and-stop-on-uncertainty).
