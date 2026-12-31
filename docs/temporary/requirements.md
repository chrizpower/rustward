# Product requirements

Rustward is a generic Rust task executor for one trusted administrator.
The confirmed scope includes manual requests, UTC cron schedules, Git-managed
TOML definitions, a web UI, and gap reporting without replay of missed occurrences.
Ansible is the first workload. Rustward will replace the existing scheduler after separate
workload review, production preparation, and administrator approval.

Use these IDs in reviews. [Gravity](../GRAVITY.md) owns accepted architecture
policy. [Architecture](../ARCHITECTURE.md) records implementation status. The tables
preserve the original requirements and acceptance conditions. Where acceptance
was partial, the remaining mechanisms and targets are proposals.

## Functional requirements

| ID | Requirement | Acceptance condition |
| --- | --- | --- |
| F01 | Load versioned TOML task and schedule definitions. Each task has a path-derived ID, task label, program, argument list, working directory and input definitions under the accepted file layout. | Reject duplicate IDs, unknown keys, invalid references, and invalid schedules before activation. A failed reload leaves the previous valid configuration active. |
| F02 | Run a defined task from the web UI with optional inputs. | After admission, return the same run ID when the Rustward-issued manual request key, task ID and submitted inputs match. Reject changes to the task ID or submitted inputs for that key. Refreshing or closing the page does not stop the run. Show a clear error when the request is rejected. |
| F03 | Support required inputs, defaults, strings, integers, booleans, and lists of allowed values. | Validate on the server for both manual and scheduled requests. Reject undeclared inputs and values that violate the input rules. |
| F04 | Execute a program with separate arguments and a controlled environment. | Inputs remain data. Never insert them into a shell command string. Scripts use an explicit interpreter or executable. |
| F05 | Run Ansible through ordinary task definitions and an optional small wrapper. | A synthetic playbook receives the selected inventory, limit, and extra variables correctly. A second task runs a non-Ansible command through the same execution path. |
| F06 | Support the accepted strict subset of five-field cron in UTC. Schedules reference a task and fixed, validated inputs. | Show enabled state, last occurrence, next occurrence, and related runs. Test month boundaries and day-of-month/day-of-week semantics. Document the selected cron semantics. |
| F07 | Skip missed occurrences and report schedule gaps. | Restart after downtime creates no catch-up runs. Retain the affected schedule, interval, and missed count when known. Mark uncertain intervals explicitly. |
| F08 | Use one shared queue for manual and scheduled runs, with a configurable execution limit. | Default to one active run globally. Bound the queue and report rejected requests. Record further occurrences as skipped while a run for the same schedule is queued. |
| F09 | Preserve run state and execution identity. | Store the task ID, task revision, revision of task and schedule definitions, validated non-secret inputs, trigger, scheduled time if present, timestamps, exit status, and reason for failure or interruption. |
| F10 | Show live output and retained history. | Display stdout and stderr, the accepted run phases and results, and a clear truncation notice. Reconnect to a run without restarting it. Do not promise a total order between separate output streams. |
| F11 | Support cancellation and per-task timeouts. | Cancel a queued run or stop an active run through its supervisor. After a configured grace period, kill remaining processes in that run’s cgroup. Hold its execution slot through local cleanup and output handling until completion. Distinguish failure, cancellation, timeout, and interruption. |
| F12 | Recover conservatively after process or host failure. | Mark uncertain active runs interrupted. Cancellation, timeout, and shutdown also block dispatch when external work remains uncertain. Do not rerun automatically. Block further execution until the administrator reviews external work and acknowledges the review after completion. Preserve queued runs under Gravity P02. |
| F13 | Send failure alerts through the established mail relay. | Alert on failure, timeout, interruption, and schedule gaps. Record notification failure separately from task failure. Batch gap reports after restart. |
| F14 | Let the administrator pause scheduling. | When the administrator pauses all schedules, stop new scheduled requests and report the paused interval. Queued runs can still start, and manual requests remain available. The administrator can pause dispatch separately. Queued runs wait and active runs continue. Resume does not replay skipped occurrences. Task and schedule editing remains in Git. |
| F15 | Provide configuration validation and service diagnostics. | A CLI validation command needs no live hosts or production secrets. Health, readiness, and bounded metrics expose scheduler/storage failures without secrets. The accepted [telemetry contract](operations.md#telemetry) requires structured service logs and private `/metrics` collection by the monitoring service. |

## Non-functional requirements

| ID | Requirement | Proposed measure or verification |
| --- | --- | --- |
| N01 | Small deployment | One native Rust service with embedded web assets and one private application-state directory. Default to local SQLite. Permit local or remote PostgreSQL for new installations. Require no broker, custom worker service or frontend server. Select the supervisor at startup under P01. Ansible and other task programs are separate runtime dependencies. |
| N02 | Low overhead | Target idle RSS at or below 64 MiB on the selected Linux host with 100 tasks, 100 schedules, and 10,000 retained run records. Exclude child processes and filesystem cache. Record actual results before acceptance. |
| N03 | Responsive control path | Target p95 request acceptance below 250 ms and local process start below 1 second when a slot is free. Target visible output delay below 1 second. Measure on a stated host under the agreed workload. Exclude task setup and execution time. |
| N04 | Durable state | Acknowledge a request only after durable storage. A storage error prevents new execution and changes readiness. Test forced termination around acceptance, dispatch, and completion. |
| N05 | Bounded resource use | Use the P07 defaults of 100 queued runs, an output limit per run of 10 MiB, 30 days of retention and a total output limit of 1 GiB. Make limits configurable. Keep draining output after truncation. Do not block a child when output reaches the limit. Bound metadata and transient buffers too. Configure per-run memory, process-count, and CPU controls through the selected supervisor, and preserve host capacity for the control service. On storage failure, close admission and dispatch, report incomplete output and stop active local runs under P06. |
| N06 | Restricted service access | Run as a dedicated unprivileged account, bind to loopback, and use private HTTPS through Nginx. Require one administrator access check at the proxy. No user database, roles, or public registration. |
| N07 | Protected browser actions | Authenticate UI, API, output streams, and diagnostics as appropriate. Protect state-changing requests against CSRF, reject cross-origin access, and escape run output before display. |
| N08 | Secret handling | Use protected references to the established secret store. Keep secrets out of task definitions, stored inputs, URLs, diagnostics, and command previews. Preserve named-file delivery and explicit one-time delivery on both supervisors. Consume one-time authorization before decryption. Test with synthetic secrets. Task programs remain responsible for safe output, including Ansible no_log. Generic output filtering cannot guarantee secret removal. |
| N09 | Reproducible runs | Record the application version, task revision hash, Git commit, and runtime identity. A queued run uses its task snapshot and prepared runtime, or fails explicitly if they are unavailable. |
| N10 | Recoverable operations | Document persistent paths, backup, isolated restore, release rollback, schema compatibility, and shutdown behavior. Prove restore with synthetic history and definitions before migration. |
| N11 | Maintainable implementation | Use stable Rust, a committed lockfile, a small dependency set, format/lint checks, and focused tests for execution, scheduling, recovery, and HTTP access. Prefer established libraries over custom parsers or cryptography. |
| N12 | Supported platform | Run on Linux x86-64 and ARM64 with either P01 supervisor. Build shared code and run shared unit tests on macOS. Validate the production baseline before release. Development tests must not need fleet access or private Vault credentials. |

On 31 December 2026 the user revised N01 and accepted these N10 requirements.
SQLite implements first use, binding, critical startup checks and same-version
restore. Upgrades, periodic checks and PostgreSQL remain pending.
Keep one execution host and one database. Bind
their identities on automatic first use. Preserve existing state on ambiguity.
Use one non-superuser PostgreSQL account. Apply a complete bounded upgrade
in one offline transaction. Require a verified recovery point before destructive
changes or substantial conversions. Test recovery from interruption, an
unknown commit outcome and a missing binding. Never revert after possible
new writes. Verify critical state before operation and run full checks
periodically. From 1.0 support direct upgrades and same-backend restore
within each major release. Current development databases need no migration.

P07 accepts the queue and output defaults listed under N05, with the permanent-key
exception. Optional per-run memory, task count, and CPU limits are implemented
on both supervisors. N02/N03 performance figures remain proposed measurement targets. None
of these figures is evidence of measured behavior.

## First-version exclusions

These exclusions retain their original proposal status except where explicitly
accepted by Gravity or the execution contracts.

- Distributed workers, high availability, remote agents, and multi-tenancy.
- User management, per-task permissions, SSO, and an internal credential vault.
- Workflow graphs, task dependencies, automatic retries that create new runs, and artifact browsers.
- Automatic discovery of inventories/playbooks and structured Ansible host/task
  result views. Preserve ordinary output first.
- Built-in container orchestration, Git hosting, and per-run dependency installs.
- Interactive terminal sessions or prompts. Unattended tasks must receive all
  required inputs and credential references before execution.
- Browser editing of commands or schedules and arbitrary shell entry.
- A plugin framework or separate Ansible execution engine.

## Acceptance evidence

The [isolated-host suite](acceptance.md#case-criteria) owns A01–A10
criteria. [Gravity](../GRAVITY.md#scenario-checks) owns the accepted scenario
checks across execution, scheduling, review, retention, and restore.

## Open proposals and verification

The service implements UTC scheduling, bounded output polling, explicit reload,
and offline backup and restore. See [operations](operations.md) for their
interfaces and failure handling.

- Review any proposed task-specific exception to uncertainty blocking against P02.
- Verify runtime dependency updates and failed preparation on the deployment host.
- Verify durability under host power loss. The existing crash and storage tests
  cover process failure and injected faults.
- Verify release rollback compatibility. Check restore with missing run output and
  alert delivery. Measure resource use and latency during the deployment
  rehearsal.

## Release and workload gates

Schedule cutover keeps one active owner per schedule. A compatibility review
must check representative manual tasks, typed workload inputs, pinned
dependencies, production secret and SSH handling, delivery of alerts, and
independent backup freshness monitoring. Verify isolated restore and a usable
rollback before cutover.

Review a sanitized workload export from the existing scheduler before claiming workload
compatibility. Verify the supported CPU architecture and
Linux baseline before release. Verify private web access and restore on the deployment host. Resolve
production secret references and metadata bounds. Verify configured resource
limits on the deployment host. Production access, schedule migration, and deployment require
separate authorization. Deployment configuration belongs in
the deployment repository.
