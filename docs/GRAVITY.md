# Rustward constraints and principles

User decisions since 2026-11-07. Follow [AGENTS.md](../AGENTS.md).

## Intent and use

One trusted administrator operates Rustward and reviews uncertain work.
Support manual requests and UTC cron schedules for generic commands. Keep
task and schedule definitions in Git-managed TOML. The web UI accepts declared
inputs, shows live output and history, and provides operational controls.
Alert on failure, timeout, interruption and schedule gaps. Keep credentials
out of definitions, stored inputs and diagnostics.

Prioritize safe recovery, bounded resources, fixed execution inputs and a
small operational boundary. Task owners remain responsible for external effects.
Cite the applicable rule and requirement IDs in reviews. Only accepted rules
govern implementation. Scenarios specify required evidence.

## Domain language

Read [GLOSSARY.md](GLOSSARY.md) before work that uses domain concepts. Use
accepted terms within their contexts and follow the [domain language
maintenance rules](../AGENTS.md#domain-language-maintenance).

## Rules

### C01: Rust and generic execution

- **Type and status:** Constraint; confirmed product requirement and repository instructions.
- **Rule:** Implement Rustward in Rust. Use the same execution core for ordinary
  commands and Ansible. Keep Ansible-specific behavior outside the core. Keep
  production deployment in the deployment repository. Implementation does not authorize
  live tasks, migration, or deployment. Use synthetic inputs and credentials.
- **Reason and cost:** Preserve a reusable execution model. Workloads need their
  own definitions and runtime preparation.
- **Check:** Run a generic command and a synthetic Ansible task through the same
  path. Review dependencies for workload-specific coupling.
- **Revisit:** A product scope change requires an explicit decision.

### P01: One service with established Linux supervision

- **Status:** User decisions on supervision (2026-12-27) and storage
  (2026-12-31). SQLite binding is implemented. PostgreSQL is pending.
- **Rule:** Use one unprivileged Rust service with embedded web assets.
  Bind one private application-state directory to one database. Default
  to local SQLite. Allow local or remote PostgreSQL for new installations.
  Keep execution and output local. A database outage invokes P06.
  Select systemd (default, Debian 13 user manager 257) or native Linux
  at startup. Native runs use delegated cgroup v2. Require no systemd component
  for ordinary native tasks. Bind the supervisor at dispatch. Require that
  supervisor for recovery. Keep P02, P06 and P07 on both paths. The private
  proxy authenticates the administrator. Protect browser actions in Rustward.
- **Reason and cost:** Support hosts without a user manager. Verify delegation,
  permissions and isolation on an isolated host. Grant no broad privileges.
- **Check:** Verify unit permissions, process cleanup, and concurrent run
  isolation. Verify proxy access enforcement and browser request protection.
- **Revisit:** New platforms, multiple administrators or host failure tolerance.

Platform decision (2026-11-20). Execute on Linux x86-64 and ARM64.
Build and test shared Rust code on macOS. Isolate Linux and systemd APIs.

### P02: Preserve accepted work and stop on uncertainty

- **Type and status:** Accepted principle.
- **Rule:** If external work is uncertain, preserve queued runs and block new
  starts until the administrator reviews and acknowledges it. Do not
  automatically retry interrupted runs. Local process cleanup is not proof
  that external work stopped. For planned restart or upgrade, pause new starts
  and wait for active runs to finish before restart. Unexpected shutdown uses
  recovery and review. A forced maintenance stop must not silently bypass this
  policy. Each acknowledgement records one completed run, its reviewed evidence,
  remaining uncertainty, and reason to resume. The administrator can explicitly accept
  remaining risk; acknowledgement does not prove external completion or change
  a run's result. Other dispatch blocks still apply.
- **Reason and cost:** Avoid unsafe overlap and repeated external changes.
  Review can delay the queue; draining can delay maintenance. Continuing after
  local cleanup would reduce delay but would not resolve external uncertainty.
- **Check:** Inject failure around launch and completion. Confirm queued
  runs remain blocked, interrupted runs are not retried, and planned maintenance
  waits for active runs. Test stale evidence and atomic acknowledgement.
- **Revisit:** Independent task survival across upgrades requires a separate
  lifecycle and output-capture decision.

### P03: Prepare fixed runtimes outside execution

- **Status:** Accepted.
- **Rule:** Prepare runtimes externally. Admission fixes the runtime for queued
  and active runs. Do not fetch code or install dependencies during execution
  except for the declared repository fetch below.
- **Task repositories:** The administrator selected SSH fetch at dispatch.
  Admission fixes the source and branch. Before launch, record the commit
  observed by the fetch. Use its read-only checkout through completion,
  including after a force-push. Fetch failure prevents launch.
- **Checkout storage:** On 2026-12-16 the administrator accepted online removal
  of disposable checkouts under storage pressure. Protect every preparing and
  active run through local cleanup and retain checkouts for unresolved review.
  Skip removal when protection is uncertain. Keep the commit and manifest
  digest in retained history. The source repository owner keeps Git history,
  backups and rollback copies. Rustward cannot guarantee historical replay.
  After reclamation, allow one preparation retry for the same commit before
  launch. The run deadline still applies. P02 governs interrupted runs.
- **Shared Python environments:** The administrator prepares them offline.
  Dispatch pins the active version per run.
- **Reason and cost:** Keep runtimes stable and pick up branch updates while
  queued. Dispatch needs remote access. Referenced trees need storage.
- **Check:** Change the runtime and branch while queued and again while active.
  Verify the admitted runtime and the commit selected at dispatch.
- **Revisit:** Other automatic preparation or mutable code requires a decision.

### P06: Stop on state or run output storage failure

- **Type and status:** Principle; accepted in this interview.
- **Rule:** If state or run output storage fails, close admission and dispatch and stop
  active local work. Require review when external work is uncertain. Do not
  report a durable success without evidence. Discard output beyond the output
  limit per run and keep draining both streams. This truncation is normal.
- **Reason and cost:** Prevent unrecorded execution and continued loss of
  evidence. A storage fault can interrupt useful work. Letting active runs
  finish would reduce interruptions but can lose their results.
- **Check:** Inject metadata and output write failures. Confirm admission and
  dispatch close and local stopping does not depend on another successful
  database write. Check output flooding separately from storage faults.
- **Revisit:** Changing how Rustward stops active runs requires an explicit decision.

### P07: Enforce configurable resource bounds

- **Type and status:** Principle; defaults accepted in this interview.
- **Rule:** Start with one active run, a queue of 100 runs, a 10 MiB output
  limit per run, a 1 GiB total output limit, and 30-day retention.
  Retention must preserve queued and active run records and records
  needed to review external work. Completed history can expire. Protect
  retained review output until acknowledgement. Reserve the full output limit
  per run at dispatch. Remove eligible output in completion order to make room.
  Keep the run queued if protected output and existing reservations leave too
  little capacity.
  Make these limits configurable and enforce them. Metadata and transient
  buffers also need bounds; their values remain open. Exception accepted by the
  user on 2026-11-08: compact records for admitted manual request keys remain
  indefinitely with no fixed storage ceiling. Monitor their cumulative growth.
  Other metadata bounds and P06 storage-failure behavior still apply.
- **Reason and cost:** Prevent task activity from exhausting service resources.
  Bounds can reject requests or remove retained output. Protected output can block
  dispatch. Permanent key records grow with admissions and require monitoring.
- **Check:** Exercise queue saturation, output flooding, and retention under
  load. Measure rather than infer memory and response-time behavior.
- **Revisit:** Change defaults using workload evidence. The 64 MiB idle RSS
  target and latency targets remain proposals.

## Accepted console design rules

Follow [console design](DESIGN.md) for all console changes. Check affected
views in both themes.

## Accepted configuration ownership and identity

The user accepted these rules on 2026-11-08.

Keep service settings separate. Only TOML defines tasks and schedules,
one file each. The selected database retains state. Allow nested folders.
Derive IDs from paths relative to each root without `.toml`. Tasks and schedules
have separate ID scopes. Start each component with a lowercase ASCII letter.
Then allow lowercase ASCII letters, digits and hyphens. Prohibit symlinks
and a second ID field in definition files.

Validate the complete set before activation. Keep the previous set on error.
Preserve admitted runs. Relative paths distinguish equal filenames in
different folders. Moving a root preserves IDs. Moving files within it
changes IDs and requires reference updates. A renamed schedule inherits no
pause state or occurrence history automatically. Never replay missed
occurrences. Test these cases, invalid references and symlinks. Changes to
ownership or identity require a user decision.

On 2026-12-29 the user revised the task revision rules. SQLite implements them.
Calculate revisions deterministically at load and reload,
independently of storage format. Apply defaults first. Ignore comments,
formatting, TOML key order and explicit defaults. Preserve argument order.
Store immutable execution instructions once per task revision, which
includes the task ID and credential name, scope and delivery. Check shared
access at dispatch using the active service settings. A label edit changes only the revision of task and
schedule definitions, which excludes service settings and definition roots.
Save each run’s label and both revisions at admission to preserve history.
After a label edit, verify that two runs share a task revision and show
their original labels.

## Accepted telemetry scope

On 2026-11-08, the user accepted structured service logs and private
Prometheus-compatible `/metrics` for monitoring. Keep run output and sensitive
data out of service logs. Use bounded metric labels and keep the endpoint
private and read-only. P06 governs state and run output failures. Production
collection belongs in the deployment repository.

## Accepted operational controls

The user approved these independent controls on 2026-11-08.

- Pausing scheduling records known occurrences as skipped. Manual requests remain
  available. Resume never replays skipped occurrences. A known pause alone
  creates no schedule gap.
- Pausing dispatch stops new starts. Active runs continue.
- Closing admission rejects all new requests. Queued runs remain eligible.

See the [glossary](GLOSSARY.md).

## Admission and scheduling

Bind a manual request key at successful admission. Compare retries with the
original task ID and submitted inputs before defaults. A matching retry
returns the original run ID, including after history removal. Report removed
history explicitly. Reject changes to an admitted payload. A rejected request
can be corrected and evaluated again with the same key.

Use five-field UTC cron with numbers, lists, ascending ranges, and standalone
`*`. Reject steps and extensions. Require one day field to be `*`. Use an
established parser and evaluator. Each occurrence belongs to one schedule ID
and UTC due time. Track the schedule revision separately. Schedule edits
do not reopen handled occurrences. Skip missed occurrences and report periods without
reliable evaluation as gaps. Keep at most one queued run per schedule within
the shared queue limit. Record further due occurrences as skipped while it
remains queued.

## Application-state management

SQLite implements automatic first use, bounded upgrades and periodic
verification. On 2026-12-31 the user approved the one-use file. Consume it
after saving the pending identity. Never replace missing state. Verify a
recovery point before conversion. Stop on ambiguity. Never rewind after
possible writes. From 1.0 support direct upgrades and same-backend restore
within a major version. Require verified compatibility before rollback.

## Application-state restore

Restore begins with admission and dispatch closed. Review restored queued and
active runs before execution. They may have completed after the backup.
Never replay restored work automatically. Start a new manual-key issuer
generation. Known old keys identify restored admissions. Reject unknown keys
from old generations. Normal restart preserves the issuer generation.

## Scenario checks

| Source and trigger | Component and conditions | Required response and success measure |
| --- | --- | --- |
| P02: Service dies during external work | Recovery; one run is active and others are queued | Keep queued runs blocked until acknowledgement. Do not retry interrupted runs automatically. |
| P02: Administrator requests planned maintenance | Dispatch; a run is active | Pause new starts; finish active runs before restart |
| P03: Prepared runtime changes | Queue and executor; admitted runs remain queued | Queued runs retain the original runtime. New admissions can select the new runtime. |
| P06: A write fails | State or run output storage; a run is active | Close admission and dispatch; stop local work; require review if external work is uncertain |
| P07: Output exceeds 10 MiB | Output capture; default limits apply | Mark truncation, continue draining, and keep buffers and retained output bounded |
| P02: Administrator accepts remaining risk | Review; an interrupted run has incomplete external evidence and dispatch is paused | Record evidence, uncertainty, affected runs, and reason; retain interrupted result; dispatch stays paused |
| P07: Retention age expires | History cleanup; an interrupted run needs review of external work | Preserve the review record; do not treat age alone as permission to delete it |
| Accepted controls: Schedule is paused | Scheduler; a due occurrence is known and evaluation remains reliable | Record a skipped occurrence, not a gap; do not replay it on resume |
| Admission contract: Old request is retried | Admission; run history is deleted but its permanent key record remains | Return original run ID and history-removed response; create no new run |
| Restore contract: Backup lacks a later admission | Restored service; old-generation key is unknown | Reject the key; create no run; keep restored queued runs blocked for review |
| Retention contract: Protected output fills the total output limit | Dispatch; a queued run cannot reserve its full output limit | Keep the run queued, report the block, and preserve protected output |
| Confirmed scope: Service misses cron times | Scheduler restarts after downtime | Execute no missed occurrence; report the gap and select a future occurrence |

## Release and production boundaries

License [Apache 2.0](../LICENSE). Workload compatibility, production access
and migration need separate evidence and approval. No distributed execution
or other scope extensions.

Residual risks are uncertain external effects, host-specific unit permissions,
single-host availability, cumulative permanent-key storage, and faults that
prevent durable records. Resolve mechanisms with specifications and synthetic
failure tests. Scenario reasoning does not prove execution behavior.

## Changes and exceptions

Follow accepted rules. Resolve conflicts with authorized exceptions,
a compliant path or a user decision. Continue unaffected work. Principle
exceptions cannot waive constraints or invariants. Preserve rule IDs,
temporary choices and review conditions. Record reason, scope and authority
for changes or retirement. Never weaken rules to fit code. Agent proposals
require acceptance.

Apply these practices with or without the Gravity skill.

- **QAW (Quality Attribute Workshop):** Check dominant drivers with scenarios.
  Record source, trigger, component, conditions, response, and success measure.
  Preserve known targets and mark unknown values.
- **TOGAF architecture principles:** State each rule, reason, permitted choices,
  and practical costs. Compare a plausible alternative for disputed rules.
- **ATAM (Architecture Tradeoff Analysis Method):** Check priority scenarios for
  sensitive decisions, quality interactions, risks, and missing evidence.
  Separate proposed targets, accepted requirements, and measured results.

Ask about unresolved choices that can change affected rules. Reuse known answers
and respect explicit deferrals. Use ASD-STE100 Simplified Technical English
adapted to software terminology.

### Decision history

The user accepted C01, P01, P02, P03, P06 and P07 on 2026-11-07.
P02 lets active runs finish during planned shutdown. The user also requested separate glossary maintenance rules.

On 2026-11-08 the user accepted the glossary, execution contracts and
document roles. The following decisions apply.

- P02 permits acknowledgement of remaining risk. Keep operational controls
  separate and require restore review. The P07 permanent request key exception
  replaces expiry. Other bounds and P06 still apply.
- Use TOML in place of YAML and `toml::Value` for submitted inputs. Preserve
  version 1 task fields, domain rules, stored identities and normalized
  snapshots. Workloads own their external formats, including Ansible inventory.
- Apply the [file layout and identity rules](#accepted-configuration-ownership-and-identity).
  Exclude service settings from the revision of task and schedule definitions.
  Preserve stored revisions and request identity across schema changes.
- Use the [UTC cron subset](#admission-and-scheduling), FIFO and `NotQueued`
  for cancellation races. Require conservative recovery and cleanup evidence.
- Start the timeout at dispatch. New tasks default to one hour. Allow a
  separate grace period.
  The first durable result wins unless incomplete output changes Success
  to Interruption and requires review.
- Keep a synthetic test adapter alongside P01 supervisors. Require isolated
  host evidence. Transient units must preserve P02, P06 and P07.

On 2026-11-09 the user accepted [one review note for one completed run](ARCHITECTURE.md#administrator-review-and-acknowledgement)
with unchanged evidence. Under P01 the service and credential
client share one non-root UID. Use separate preparation and workload accounts.
The user approved one fixed workload UID with per-run isolation on 2026-12-27.
Permit writes only to the run directory, private /tmp and /dev/shm, and
/dev/null. Give programs no capabilities or new privileges. Pin host
dependencies and use a clean environment. Preserve history.

The user selected shared Python environments on 2026-12-01 and run numbers,
queue time and run duration on 2026-12-14. On 2026-12-17 the user selected
cleanup time since observation or recovery and approved the revised glossary.
Use the same terms for user actions, implementation and tests. Keep existing
interface names for compatibility.
