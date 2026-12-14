<script lang="ts">
  import { tick } from 'svelte';
  import { api, control, type Admission, type RunReference, type RunRow, type ServiceStatus } from './api';
  import ActionButton from './ActionButton.svelte';
  import PagedList from './PagedList.svelte';
  import RunTable from './RunTable.svelte';
  import TaskSchedules from './TaskSchedules.svelte';
  import TaskForm from './TaskForm.svelte';
  import { cancellationMessage, href, label, type Actions } from './view';

  let { actions, status: service }: { actions: Actions; status?: ServiceStatus } = $props();
  let tasks: { reload(): Promise<void> };
  let selectedTask = $state<string>();
  let busy = $state(false);
  let feedback = $state('');
  let feedbackRun = $state.raw<RunReference>();
  let status: HTMLDivElement;

  async function showResult(message: string, run?: RunReference) {
    feedback = message;
    feedbackRun = run;
    await tick();
    status?.focus();
  }

  async function submitted(run: Admission) {
    if (run.status === 'history_removed') {
      await showResult('Request accepted. The run has expired from history.');
      return;
    }
    const accepted = 'Request accepted';
    await showResult(accepted, run);
    try {
      const state = await control('status', { run_id: run.run_id });
      if (state && feedback === accepted && feedbackRun === run) {
        feedback = [label(state.phase), state.result].filter(Boolean).join(' · ');
      }
    } catch (error) {
      if (feedback === accepted && feedbackRun === run) actions.showError(error);
    }
  }

  async function cancel(run: RunRow) {
    const reply = await control('cancel', { run_id: run.run_id });
    await showResult(cancellationMessage(reply.status), reply.status === 'NotFound' ? undefined : run);
  }
</script>

<h1>Tasks</h1>
{#if service?.scheduling_paused}
  <p class="notice"><strong>Scheduling paused.</strong> You can still submit manual runs. Rustward skips missed occurrences.</p>
{/if}
{#if service?.paused}
  <p class="notice"><strong>Dispatch paused.</strong> Queued runs will wait. Active runs continue.</p>
{/if}
<span class="visually-hidden" id="task-schedule-effect">A schedule pause stops new requests from that schedule. Queued runs can still start.</span>
<div class:visually-hidden={!feedback} class="feedback" role="status" tabindex="-1" bind:this={status}>
  {#if feedbackRun}
    <a class="run-id" href={href('run', feedbackRun.run_id)}>Run #{feedbackRun.run_number}</a>{' · '}
  {/if}{feedback}
</div>
<PagedList {actions} bind:this={tasks} load={(after: string | undefined, signal) => api('tasks', { after }, signal)} cursor={task => task.id}>
  {#snippet row(task)}
    {@const open = selectedTask === task.id}
    <div class="entry">
      <div class="identity">
        <a href={href('task', task.id)}>{task.label}</a>
        <div class="muted">{task.id}</div>
      </div>
      <TaskSchedules {task} {actions} paused={service?.scheduling_paused} reload={() => tasks?.reload()} />
      {#if task.has_inputs === false && !open}
        <TaskForm id={task.id} direct {actions} openRun={submitted} bind:busy />
      {:else}
        <button type="button" aria-expanded={open} aria-controls={'run-form-' + task.id}
          aria-label={open ? `Hide run form for ${task.id}` : `Configure and run ${task.id}`} disabled={busy}
          onclick={() => { selectedTask = open ? undefined : task.id; }}>
          {open ? 'Hide run form' : 'Configure and run'}
        </button>
        <div class="task-run-form" id={'run-form-' + task.id} hidden={!open}>
          {#if open}
            <TaskForm id={task.id} {actions} bind:busy openRun={run => {
              selectedTask = undefined;
              void submitted(run);
            }} />
          {/if}
        </div>
      {/if}
    </div>
  {/snippet}
</PagedList>

<h2>Queued and active runs</h2>
<PagedList {actions} load={(before: number | undefined, signal) => api('runs', { unfinished: true, before }, signal)}
  cursor={run => run.sequence} empty="No queued or active runs." more="Show more runs">
  {#snippet list(runs)}
    <RunTable {runs} name="Queued and active runs">
      {#snippet runAction(run)}
        {#if !run.result}
          <ActionButton {actions} destructive action={() => cancel(run)} name={`Cancel run #${run.run_number}`}>Cancel run</ActionButton>
        {/if}
      {/snippet}
    </RunTable>
  {/snippet}
</PagedList>

<style>
  .entry {
    display: grid; grid-template-columns: 40% 1fr auto; grid-template-areas: "task schedule run";
    gap: .75rem; padding: .875rem 1rem;
  }
  .identity { grid-area: task; min-width: 0; }
  .identity .muted { font-size: .875rem; overflow-wrap: anywhere; }
  .entry > :global(button) { grid-area: run; justify-self: end; }
  .task-run-form { grid-column: 1 / -1; min-width: 0; }
  .feedback { overflow-wrap: anywhere; }
  .feedback .run-id { white-space: nowrap; font-weight: 650; }
  .task-run-form :global(form) { border: 0; padding: 0; }
  @media (max-width: 47.5rem) {
    .entry { grid-template-columns: 1fr auto; grid-template-areas: "task run" "schedule schedule"; }
    .entry > :global(button) { max-width: 8rem; font-size: .875rem; }
  }
  @media (max-width: 24.5rem) {
    .entry { grid-template-columns: 1fr; grid-template-areas: "task" "schedule" "run"; }
    .entry > :global(button) { max-width: none; justify-self: start; }
  }
</style>
