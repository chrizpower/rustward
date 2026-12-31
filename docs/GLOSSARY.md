# Rustward glossary

Rustward runs tasks for one administrator. A task defines the work. A request
asks for it. A run exists once Rustward accepts the request.

Use these terms in conversation, requirements, the console, code and tests.
Use verbs for actions and nouns for recorded results. For example, **Cancel run**
asks for a stop. **Cancellation** means that request determined the result.
Use **run** for Rustward work. A systemd job keeps its own meaning. A retry
does not create a separate attempt entity.

The first two groups cover the work, the people and the controls. The remaining
groups answer specific questions.

## What did I ask Rustward to do?

**Task** A reusable definition of work. You can request many runs of the same
task. Use “task definition” when you mean the settings someone edits.

**Request** A submission that asks Rustward to run a task with specified inputs.
A rejected request creates no run.

**Run** One instance of a task, created when Rustward accepts a request. A run
can finish without starting its program.

**Trigger** What prompted a request, either a manual submission or a schedule
occurrence.

**Run number** The number people use to refer to a run, such as #42. Numbers
follow admission order across tasks in one database and can have gaps.

**Run ID** The stable identifier Rustward assigns to a run at admission.

**Administrator** The person who operates Rustward and decides whether it is
safe to resume dispatch.

## Can the run start?

**Admission** The point when Rustward accepts a request, saves the queued run
and assigns its ID.

**Dispatch** Rustward takes a run out of the queue, reserves a slot and begins
preparation. The run’s time limit starts here.

**Supervisor** The component that starts, observes and stops the local
processes for a run. Rustward records the supervisor at dispatch.

**Execution slot** Capacity for one active run. The run holds its slot from
dispatch through completion.

**Active run** A run that holds an execution slot. Its phase is Launching,
Running or Cleaning up.

**Pause scheduling** Stop new scheduled requests for one schedule or all
schedules. Manual requests remain available. Queued runs can still start.

**Pause dispatch** Keep queued runs waiting. Active runs continue. Rustward can
still accept requests.

**Admission closed** Rustward rejects new requests. By itself this does not stop
queued or active runs.

**Dispatch blocked** A condition prevents queued runs from starting. Examples
include a pending review and insufficient space for output.

## Where is the run now?

**Run phase** The current stage of a run. Each run has one phase at a time.

**Queued** The run is in the queue, waiting for dispatch.

**Launching** Dispatch has begun. Rustward has yet to confirm a program start or
record a result. This phase includes preparation.

**Running** Rustward has confirmed that the program started and has recorded
neither an exit nor a decision to stop it. A short run can go from Launching
to Cleaning up if the program exits between observations.

**Cleaning up** The run has a result. Rustward still needs to finish work such
as stopping processes or saving output.

**Completed** The result is final. Any required local cleanup and output
handling have finished.

## What happened?

**Run result** The recorded outcome of a run. A result can appear during
Cleaning up. It is final at completion.

**Success** The program exited successfully. Rustward must verify output
handling before the result is final. Check external effects separately.

**Failure** Preparation or launch failed, or the program exited unsuccessfully.

**Cancellation** A cancellation request prevented dispatch or caused Rustward to
begin stopping an active run.

**Timeout** The run reached its time limit and Rustward decided to stop it. The
limit starts at dispatch and includes preparation.

**Interruption** Rustward lacks the evidence to report a reliable outcome. For
example, it could not verify output after an apparent success.

## How long did it take?

**Queue time** Time from admission until dispatch or cancellation in the queue.

**Run duration** Time from dispatch to completion, including preparation and
cleanup. A run cancelled in the queue has no duration.

**Cleanup time** How long this service has observed the run in Cleaning up.
After a restart, “Cleanup time since recovery” excludes earlier waiting and
downtime.

**Grace period** The time Rustward gives processes to stop after the first stop
request. It then forces any remaining processes to stop. Cleanup can take
longer.

## Should I try again?

**Manual request key** A key Rustward issues to recognize a repeated manual
request. After admission, the task ID and submitted inputs must match the
original request.

**Retry submission** Send the same request again with its original key. An
accepted request returns the same run ID even after history expires.

**Run again** Request a new run of the task. It gets a new ID and can use a
newer task definition or commit.

## Why did the schedule create no run?

**Schedule** A rule that specifies a task, fixed inputs and the UTC times to
request runs. A schedule revision identifies a version of the rule. An edit does
not reopen earlier occurrences.

**Occurrence** One time a particular schedule is due. Its identity is the
schedule ID and UTC due time.

**Skipped occurrence** A known due time when Rustward created no run and
recorded why. Rustward never replays skipped occurrences.

**Schedule gap** A period when Rustward could not reliably check a schedule. The
number of missed occurrences can be zero or unknown.

## Is it safe to continue?

**Local cleanup** Rustward confirms that all local processes for this run have stopped
and any private credential directory is gone.

**External work** Activity or effects outside the processes Rustward supervises,
such as a remote backup. The external outcome is what actually changed.

**Uncertain external work** Rustward cannot tell whether external work continues
or what it changed. Dispatch stays blocked until the administrator reviews the
evidence and acknowledges the review.

**Review external work** Check what happened outside Rustward’s supervision and
what remains uncertain. Review can begin before completion.

**Acknowledge review** After completion, record the checks, remaining risk and
reason to allow dispatch. This clears one block only if the reviewed evidence is
unchanged.

**Recovery** After a restart, Rustward checks retained runs against available
evidence. It never repeats a start.

**Restore review** After restoring a backup, the administrator decides which
queued runs to keep or cancel. For each active run, confirm the original
processes have stopped before recording Interruption.

## What did the task use?

**Task snapshot** The task as it was at admission, including the execution
instructions and the label saved for that run. Later edits do not change it.

**Task revision** The version of a task's execution instructions and task ID.
Changing credential name, scope or delivery changes this revision.
Changing only the task label or the access list leaves it unchanged.

**Task ID** The path of the task file relative to the task root, without the
`.toml` extension. Moving the file within that root changes the ID.

**Task label** The text people see for a task. Use its task ID to identify it.
Each run keeps the label in effect at admission.

**Input** A named piece of data a task can use. The task defines its type,
whether it is required and any default or allowed values. An input ID identifies
the input within that task.

**Submitted inputs** The values the request supplied before Rustward applied
defaults. Omitting a value differs from supplying its default.

**Input value** The value Rustward uses for an input, whether supplied or taken
from a default. An optional input can have no value. A required input must have
a value after defaults apply.

**Program** The executable the task selects. Rustward must confirm it has
started before reporting Running.

**Argument** One value passed to the program. Spaces inside a value do not split
it into several arguments. A literal supplies its own value. Each input
reference supplies one argument, even when the same input appears twice.

**Task credential** A secret named by the task. Admission fixes the name,
scope and delivery method. Dispatch uses the current value. The default
scope limits the credential to one task.

**Shared credential** A task credential that multiple tasks can use from
one encrypted file. Each task must request shared scope and have its ID
on the credential’s access list at dispatch.

**One-time delivery** Rustward consumes the run’s authorization before
decryption and supplies one stream on standard input. A failed delivery for
run #42 requires a new run. The program can still copy or reuse the value.

## Which settings and files apply?

**Configuration** The service settings and all task and schedule definitions.
Validation checks definitions and references. It cannot prove that a program
will run.

**Application-state directory** The private local directory Rustward manages
for one installation. It holds the installation identity, run output, recovery
points and maintenance files. With SQLite it also holds the database.

**Recovery point** A protected copy Rustward prepares before a risky upgrade.
It does not replace an administrator backup or authorize replay of work.

**Service settings** Options for Rustward itself, such as storage locations and
limits.

**Revision of task and schedule definitions** The version of all task and
schedule definitions together, including their IDs and the task labels.
Changing only a task label changes this revision. Service settings and
definition roots are excluded.

**Schedule ID** The path of the schedule file relative to the schedule root,
without the `.toml` extension. Task and schedule IDs have separate scopes.

**Prepared runtime** The fixed code and dependencies prepared in advance for a
task. The run keeps the runtime selected at admission. Keep it while any
admitted run needs it.

**Shared Python environment** A named set of Python installations that tasks can
share. At dispatch, Rustward selects the active version for the run.

**Git checkout** The read-only files for a particular Git source and commit.
Runs can share a checkout. Rustward fetches the branch at dispatch. A
preparation retry uses the same run and commit. Unused checkouts can be removed
unless a review protects them.

**Working directory** The directory where the program starts. It can be
read-only.

**Writable run directory** A directory reserved for one run to write files. It
is separate from the working directory and the prepared runtime.

## What output is available?

**Run output** The standard output and standard error Rustward captures for a
run. Service logs record Rustward’s own events.

**Output limit per run** The maximum number of bytes Rustward keeps for one run
across both streams combined.

**Total output limit** The maximum amount of run output Rustward keeps across
all runs.

**Output reservation** Space Rustward sets aside at dispatch for the run’s full
output limit until completion.

**Truncated output** Rustward discarded output beyond the per-run limit.
Reaching the exact limit discards nothing.

**Retention** How long Rustward keeps completed run history and output. It can
remove output sooner to free space. History can outlast output. Keep queued and
active runs and preserve evidence needed for unresolved reviews.

**Storage failure** A storage error prevents Rustward from saving state or run
output, or from creating the writable run directory. Rustward closes admission
and dispatch and stops active local work.

## Sources and scope

The user approved these terms on 17 December 2026 to give administrators,
product managers and developers one vocabulary. The definitions preserve
the distinctions from the November interviews and the December decisions on
shared Python environments, run numbers, timing, checkouts and program start.
The cleanup timer measures the observed wait and starts again after recovery.

On 27 December 2026 the user approved the supervisor and credential terms
to distinguish delivery from use and dispatch from admission.

On 29 December 2026 the user revised the task revision and snapshot terms
so that runs can share execution instructions and keep their original labels.
SQLite now uses these meanings.

On 31 December 2026 the user selected one application-state directory and
automatic recovery points to simplify administration. SQLite uses the directory.
Automatic recovery points remain pending.

On 31 December 2026 the user selected explicit task access for
[shared credentials](https://github.com/chrizpower/rustward/issues/35)
to permit one rotation for multiple tasks. During SQLite integration the
user confirmed that scope identifies the selection and the access list
governs dispatch. This keeps queued work subject to revocation.

See [Gravity](GRAVITY.md) for accepted policy, [architecture](ARCHITECTURE.md)
for implementation status and [console design](DESIGN.md) for presentation.
A definition alone does not establish implementation. Rustward has no separate
bounded contexts. Mark unconfirmed meanings as proposed and follow the
[maintenance rules](../AGENTS.md#domain-language-maintenance).
