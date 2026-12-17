# Rustward glossary

Shared terms for Rustward requirements, code, tests, and operator discussions.
The user interviews of 2026-11-07 and 2026-11-08 established the initial terms.
On 2026-12-17 the user confirmed the public phase and result names and the
contract terms below to distinguish admission, execution, cleanup and review.
Mark unconfirmed meanings as proposed. Rustward has no separate bounded contexts.

A definition does not prove implementation. See [architecture](ARCHITECTURE.md)
for implementation status and [Gravity](GRAVITY.md) for accepted policy. Follow
[domain language maintenance](../AGENTS.md#domain-language-maintenance) when
changing terms. Keep mechanisms, code mappings, and work lists outside this glossary.

## Tasks and inputs

**Rustward**: A generic task executor.

**Administrator**: The one trusted person who operates Rustward and reviews
uncertain work. Operator names the same role in existing documents.

**Task** or **task definition**: A reusable definition of work with an ID,
label, executable, working directory selection, arguments, input schema and
optional credential file name.

**Task snapshot**: The task definition retained at admission. Later edits to
the definition do not change this run.

**Task credential**: A named file that supplies a secret to the task program.
Admission fixes the name. The unit uses the current contents at startup.
See [prepared runtimes](ARCHITECTURE.md#prepared-runtimes).

**Task ID**: The unique path of a task definition relative to the task root,
without `.toml`. Moving or renaming the file within the root changes its ID.

**Label**: Human-readable text for a task. It does not replace the task ID.

**Configuration**: The service settings and complete set of task and schedule
definitions. The version 2 loader reads these from separate TOML files.

**Service configuration**: Settings for Rustward itself, including definition
locations, storage paths, global resource limits, and retention. It is separate
from task and schedule definitions.

These configuration meanings and path-based identities were accepted by the
user on 2026-11-08 to separate service settings and allow grouped definitions
without duplicate ID fields. See [configuration ownership](GRAVITY.md#accepted-configuration-ownership-and-identity).

**Configuration validation**: Checking a configuration against its schema and
reference rules. It does not check program availability or execute a command.

**Input schema**: The declared inputs for a task, with their types, required
flags, defaults, and permitted choices.

**Input ID**: The name of one input within a task definition.

**Submitted inputs**: The typed values in the request before defaults.
Omitting an input and supplying its default can produce the same arguments
but different submitted inputs.

**Input value**: The typed value supplied for a declared input or its default.
TOML has no null value. An optional input without a default can be absent
when no argument references it.

**Required input**: An input that must have a value after defaults are applied.
It need not be supplied explicitly if it has a default.

**Choice list**: The permitted values for an input. A choice list constrains its
declared type; it is not a separate input type.

**Request input validation**: Checking supplied values against the selected
task's input schema, including inputs that no argument references.

**Executable**: The program selected by a task definition. The definition
uses an absolute path for a prepared runtime or a filename for a shared
Python environment.

**Argument**: One value in the ordered list passed to a program. Each
configured entry produces exactly one argument. A string with spaces
remains one argument.

**Literal argument**: An argument whose value comes directly from the task
definition.

**Input reference**: An argument entry that selects a declared input by ID and
uses its complete value. Repeated references produce repeated arguments. A
referenced input must be required or have a default.

**Argument generation**: Producing the ordered argument values after input
validation. It performs no shell expansion, splitting, or interpolation.

**Working directory**: The directory in which the task program starts. A task
selects an absolute path in the prepared runtime or a read-only Git checkout.
The checkout root is the default for a repository task. The task can select a
subdirectory. Offline validation does not check that the directory exists.

**Source policy**: The SSH repository URL and names of the access key and
known hosts files. Admission fixes the policy digest for a named source.
Rotating the contents of these files does not change the policy.

**Repository preparation**: Fetching the admitted branch at dispatch and
preparing a checkout for the selected commit. The Git cache stores objects
for reuse. The program reads the checkout.

**Git checkout**: The read-only files that Rustward prepares for one source
policy and commit. Runs can share a checkout. It is disposable after the last
reader finishes and all required reviews close. A historical reference alone
does not keep the files. The administrator confirmed this distinction on
2026-12-16 to bound storage. See [P03](GRAVITY.md#p03-prepare-fixed-runtimes-outside-execution).

## Requests and runs

**Request**: A submission asking Rustward to create a run for a task with
specified inputs. A rejected request creates no run and receives no run ID.

**Admission**: The decision to accept a request and durably record its queued
run. Admission creates the run and assigns its run ID.

**Manual request key**: A service-issued identifier bound at admission to the
task ID and submitted inputs. A rejected request can be corrected with the
same key. After admission a different payload conflicts with that key.

**Issuer generation**: Identifies the set of manual keys issued between
restores. Restart preserves it. Restore changes it and rejects unknown keys
from earlier generations. See [restore](GRAVITY.md#application-state-restore).

**Run ID**: The stable identity of a run, assigned at admission and retained
through queueing, execution, and completion.

**Run number**: The number assigned in admission order across all tasks in
one service database. A submission retry keeps the same number. Run numbers
can have gaps. The run ID remains the stable identity.

**Run duration**: Time from dispatch through completion, including setup and
cleanup. A run cancelled before dispatch has no run duration.

**Queue time**: Time from admission until dispatch or cancellation in the queue.

The user selected these terms and intervals on 2026-12-14 to make runs easy to
identify and to distinguish execution delays from time in the queue.

**Run**: One admitted execution of a task, from queue entry through completion.
A run can complete without starting its program. Two distinct admissions of
the same task create two runs.

**Submission retry**: Resubmitting the same manual request with its key.
After admission it returns the original run ID even if history has expired.
See [request identity](ARCHITECTURE.md#request-identity).

**Preparation retry**: Repeating checkout publication once for the same run
and commit after checkout cleanup frees space. It does not fetch the branch
again. See [repository preparation](ARCHITECTURE.md#repository-preparation).

**Execution retry**: Explicitly requesting a new run to repeat work from an
earlier run. It receives a new run ID. Automatic retries of interrupted runs
remain prohibited by P02.

**Queue**: Accepted runs waiting for dispatch.

**Dispatch**: The transition that reserves an execution slot and starts the
launch process. The run leaves the queue at this point.

**Launch intent**: The durable record that dispatch has authorized one start.
It does not establish that the program started.

**Launch permit**: Single-use authority to initiate that start.

**Recovery**: Reconciling retained runs with available evidence after a service
restart. Recovery never repeats a start.

**Execution slot**: One unit of local execution capacity. Dispatch reserves it
through completion. External uncertainty can still block dispatch after release.

### Run phases

**Run phase**: The current stage of a run. See the
[execution boundary](ARCHITECTURE.md#execution-boundary) and [console rules](DESIGN.md).

**Queued**: Admitted and waiting for dispatch.

**Launching**: Dispatched, with no confirmed program start or recorded result.
This includes preparation.

**Running**: The task program has started and no exit or stop decision has
been recorded. A running launcher alone does not establish this phase.

**Cleaning up**: A dispatched run has a result and awaits completion.
Stopping, local cleanup, unit release or output handling can still be pending.

**Completed**: The result is final. A dispatched run has confirmed local
cleanup and finished output handling. Cancellation in the queue can lead
directly to completion.

**Active**: A run in Launching, Running or Cleaning up. It holds a slot.
Active is a summary, not a sixth phase.

### Run results

**Run result**: The outcome selected by the first durable stop or exit
decision, subject to output verification. A result can precede completion.
For example, a run can be Cleaning up with the result Interruption.

**Success**: The program exited successfully. Final success also requires
verified output handling.
This does not prove the intended external effect occurred.

**Failure**: Preparation or launch failed, or the program exited unsuccessfully.

**Cancellation**: A cancellation request prevented dispatch or was the first
durable stop decision for an active run. A later request cannot replace an earlier result.

**Timeout**: The execution time limit caused the stop decision. The limit
starts at dispatch and includes preparation. Admission retains the selected
limit. The user accepted a one-hour default for new tasks on 2026-11-08.

**Interruption**: Rustward cannot establish a normal result. For example,
unverified output changes an apparent success to Interruption. An
interrupted run can still be active.

**Cleanup grace**: The interval from the first stop request until Rustward
forces remaining processes to stop if necessary. Cleanup time can exceed it.
Neither cancellation nor timeout proves that remote work stopped.

Avoid **job** as a synonym within Rustward and **attempt** as a separate entity.
Preserve external interface names where required. Each execution retry is a new
run. A failed launch holds its slot through completion.

## Scheduling and controls

**Schedule**: A rule that selects a task, fixed inputs, and UTC times at which
to request runs.

**Schedule ID**: The unique path relative to the schedule root without
`.toml`. Moving or renaming the file within the root changes its ID.
Task and schedule IDs have separate scopes.

**Schedule revision**: Identifies the normalized schedule definition in use
when an occurrence was evaluated. A change does not reopen past occurrences.

**Occurrence**: One schedule ID and UTC due time, even if no run is admitted.

**Schedule checkpoint**: The latest UTC minute covered by evaluation or a gap.
Moving the clock back does not move the checkpoint back.

**Trigger**: The origin of a request: manual submission or a schedule
occurrence.

**Schedule gap**: An interval during which Rustward did not evaluate a schedule
reliably. The number of missed occurrences can be zero or unknown. Rustward
does not replay missed occurrences.

**Skipped occurrence**: A known occurrence for which no run is admitted, with a
reason. For example, if this schedule already has a queued run, Rustward
skips the new occurrence. See [scheduling](GRAVITY.md#admission-and-scheduling).

**Schedule pause**: Stops new scheduled requests. Known due occurrences are
recorded as skipped. Manual requests and queued runs remain eligible. Resume
does not replay skipped occurrences. A known pause alone is not a schedule gap.

**Dispatch block**: A condition that prevents new starts, such as unresolved
external review or insufficient log capacity.

**Dispatch pause**: Prevents queued runs from starting. It does not stop active
runs or, by itself, reject new requests.

**Admission closed**: Rejects new requests from all triggers. It does not, by
itself, stop queued runs from dispatching or stop active runs.

**Planned maintenance**: An intended restart or upgrade. Accepted policy pauses
new starts and waits for active runs to finish.

An outage can produce a gap with known skipped occurrences. Queue rejection can
produce a skipped occurrence without a gap. Pause controls are independent and
can be combined; other safety blocks still apply.

## External work and review

**Local cleanup**: Confirming that the run's unit has ended, all its local
processes are gone and any private credential directory is gone. This does
not remove logs, runtime files or remote resources.

**Restore review**: The offline decision to keep or cancel each restored
queued run and to interrupt each restored active run after confirming its
original processes are gone. Release after restore review does not clear
external review. See [restore](GRAVITY.md#application-state-restore).

**External work**: Activity or effects outside the local processes supervised
for a run, such as a remote backup or service change.

**External outcome**: The actual effect of work outside Rustward's local
supervision, distinct from the local execution result.

**Uncertain external work**: Rustward lacks sufficient evidence to establish the
relevant external activity or outcome. Accepted P02 policy blocks new starts
until administrator review and acknowledgement. Task-specific evidence can
resolve uncertainty; acknowledgement can instead accept the remaining risk.
Local exit alone does not resolve it.

**Reconciliation**: Comparing recorded run state with available local and
external evidence, then recording what is known, what remains uncertain, and
what action is needed.

**External review**: The administrator checks evidence of uncertain external
work. The need for review can arise before local completion.

**Acknowledgement**: The administrator clears one completed run's dispatch
block after checking that the reviewed evidence is unchanged. Rustward records
the run, evidence, time and one note with the checks, remaining uncertainty
and reason to resume. This accepts risk without proving remote completion
or changing the result. Other blocks still apply. The user required one note
and prior completion on 2026-11-09. See the
[review contract](ARCHITECTURE.md#administrator-review-and-acknowledgement).

Stopping a local SSH client does not prove a remote backup stopped. A
persistent, known file change is an external effect, but persistence alone is
not uncertainty.

## Runtimes and revisions

**Prepared runtime**: Fixed code and dependencies prepared outside task
execution. Each run keeps the runtime selected at admission.

**Runtime preparation**: The external step that prepares fixed code and
dependency revisions before execution.

**Shared Python environment**: A named set of prepared Python environment
versions that several task definitions can use. For each run, dispatch
selects the active version. An environment version is one fixed installation
with its own ID. The administrator requested these relationships on 2026-12-01
so tasks can share dependencies while fetching Git checkouts independently.
See [shared Python environments](ARCHITECTURE.md#shared-python-environments).

**Runtime identity**: Identifies a fixed selection of code and dependencies.
New verified runtimes use the SHA-256 of a normalized runtime manifest.
Earlier identities keep their meaning.

**Host manifest**: A fixed selection of dependencies outside the prepared
runtime, including the launcher. The runtime manifest retains its content
hash. The controller checks these files before launch. The user accepted
these identities on 2026-11-09. See [prepared runtimes](ARCHITECTURE.md#prepared-runtimes).

**Runtime retention**: Keeping prepared runtimes while accepted runs still
reference them.

**Writable run directory**: A separate writable directory for one run outside its
prepared runtime. It does not replace the task's configured working directory.
Age-based retention removes it when the run expires.
The user accepted this relationship on 2026-11-09.

**Task definition revision**: Identifies the normalized task definition,
including its ID and label. An omitted field and its explicit schema default
give the same revision.

**Configuration revision**: Identifies the normalized task and schedule
definitions with their derived IDs. Service settings and definition roots
are excluded. Moving a root preserves the revision. Moving a definition
within a root changes it. The user accepted this scope on 2026-11-08.
Earlier revisions keep their meaning.

Comments, whitespace, and TOML key order do not change definition revisions.
Argument order does. Request comparison instead uses submitted values before
defaults; see [request identity](ARCHITECTURE.md#request-identity).

## Logs and retention

**Retention**: The policy that determines how long completed-run records and
output remain available.

**Run output**: Standard output and standard error captured for one run.
Service logs record Rustward events separately.

**Output evidence**: The observed and retained byte counts and truncation
status for each stream, with synchronization and recovery status. Recovery
can preserve bytes while the original counts and truncation remain unknown.
See [execution boundary](ARCHITECTURE.md#execution-boundary).

**Per-run log limit**: The maximum retained bytes across both streams of one run.

**Aggregate log limit**: The maximum total retained run output across runs.

**Log reservation**: Capacity set aside at dispatch for the full per-run
limit through cleanup. See [resource bounds](GRAVITY.md#p07-enforce-configurable-resource-bounds).

**Log truncation**: Discarding output beyond the per-run limit while continuing
to drain both streams. Exactly reaching the limit discards nothing.

**Log reclamation**: Removing eligible completed runs' output in completion
order to make room for a reservation. Run history can remain after removal.

**Checkout cleanup**: Removing eligible Git checkouts under storage pressure.
Active readers and unresolved reviews protect their checkouts. See
[repository preparation](ARCHITECTURE.md#repository-preparation).

**Retention cleanup**: Removing records or output eligible for deletion under
the retention policy. It is separate from local process cleanup. Queued and
active run records, and records needed for unresolved external review, are
protected. Retained output needed for unresolved review is protected until
acknowledgement. Completed history can expire.

**Storage failure**: A failure to store state or run logs. Rustward applies
the same safeguards to storage errors when it creates the writable run
directory. It closes admission and dispatch and stops active local work. Checkout space exhaustion
alone does not trigger this response. See [P06](GRAVITY.md#p06-stop-on-state-or-log-storage-failure).
