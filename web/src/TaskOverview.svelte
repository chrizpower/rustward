<script lang="ts">
  import { tick } from 'svelte';
  import { api, control, type Admission, type RunReference, type RunRow, type ServiceStatus, type TaskCard } from './api';
  import ActionButton from './ActionButton.svelte';
  import PagedList from './PagedList.svelte';
  import RunTable from './RunTable.svelte';
  import SearchList from './SearchList.svelte';
  import SortHeading from './SortHeading.svelte';
  import type { TableSort } from './search';
  import Timestamp from './Timestamp.svelte';
  import TaskSchedules from './TaskSchedules.svelte';
  import TaskForm from './TaskForm.svelte';
  import { cancellationMessage, href, label, taskHistoryHref, type Actions } from './view';

  let { actions, status: service }: { actions: Actions; status?: ServiceStatus } = $props();
  let tasks: { reload(): Promise<void> };
  let selectedTask = $state<string>();
  let busy = $state(false);
  let feedback = $state('');
  let feedbackRun = $state.raw<RunReference>();
  let status: HTMLDivElement;

  function checkSelection(items: TaskCard[]) {
    if (selectedTask && !items.some(task => task.id === selectedTask)) selectedTask = undefined;
  }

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
  <p class="notice"><strong>Scheduling paused.</strong> You can still request runs manually. Rustward skips due occurrences.</p>
{/if}
{#if service?.paused}
  <p class="notice"><strong>Dispatch paused.</strong> Queued runs will wait. Active runs continue.</p>
{/if}
<div class={['feedback', { 'visually-hidden': !feedback }]} role="status" tabindex="-1" bind:this={status}>
  {#if feedbackRun}
    <a class="run-id" href={href('run', feedbackRun.run_id)}>Run #{feedbackRun.run_number}</a>{' · '}
  {/if}{feedback}
</div>
{#snippet identity(task: TaskCard)}
  <a href={href('task', task.id)}>{task.label}</a>
  <div class="table-secondary">{task.id}</div>
{/snippet}

{#snippet latest(task: TaskCard)}
  {const run = $derived(task.last_run)}
  {#if run}
    <a class="run-id" href={href('run', run.run_id)}>#{run.run_number}</a>
    <span class={['status', { failure: run.result === 'failure' || run.result === 'timeout' }]}>
      {label(run.phase)}{run.result ? ` · ${label(run.result)}` : ''}
    </span>
    {#if run.review_required}<span class="status attention">Review required</span>{/if}
    <div class="table-secondary">
      {#if run.completed_ms === null}{run.dispatched_ms !== null ? 'Dispatched' : 'Admitted'}{/if}
      <Timestamp ms={run.completed_ms ?? run.dispatched_ms ?? run.admitted_ms} />
    </div>
  {:else}
    <span class="muted">No retained runs</span>
  {/if}
{/snippet}

{#snippet schedules(task: TaskCard)}
  <TaskSchedules {task} {actions} paused={service?.scheduling_paused} reload={() => tasks?.reload()} />
{/snippet}

{#snippet controls(task: TaskCard)}
  {const open = $derived(selectedTask === task.id)}
  <div class="task-actions">
    <a href={taskHistoryHref(task.id)} aria-label={`Run history for ${task.id}`}>Run history</a>
    {#if task.has_inputs === false && !open}
      <TaskForm id={task.id} direct {actions} openRun={submitted} bind:busy />
    {:else}
      <button type="button" aria-expanded={open} aria-controls={open ? 'run-form-' + task.id : undefined}
        aria-label={open ? `Hide run form for ${task.id}` : `Configure and run ${task.id}`} disabled={busy}
        onclick={() => { selectedTask = open ? undefined : task.id; }}>
        {open ? 'Hide run form' : 'Configure and run'}
      </button>
    {/if}
  </div>
{/snippet}

{#snippet form(task: TaskCard)}
  <div class="task-run-form" id={'run-form-' + task.id}>
    <TaskForm id={task.id} {actions} bind:busy openRun={run => {
      selectedTask = undefined;
      void submitted(run);
    }} />
  </div>
{/snippet}

<SearchList kind="tasks" bind:this={tasks} locked={busy || selectedTask !== undefined} onUpdate={checkSelection}>
  {#snippet list(items: TaskCard[], compact: boolean, sort: TableSort)}
    {#if compact}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can scroll the table.) -->
      <div class="table-frame" role="region" aria-label="Tasks" tabindex="0">
        <table aria-label="Tasks">
          <thead>
            <tr>
              <SortHeading {sort} field="id" title="Task" />
              <SortHeading {sort} field="last" title="Latest run" />
              <th scope="col">Schedules</th><th scope="col">Actions</th>
            </tr>
          </thead>
          <tbody>
            {#each items as task (task.id)}
              <tr>
                <td>{@render identity(task)}</td>
                <td>{@render latest(task)}</td>
                <td><div class="schedule-cell">{@render schedules(task)}</div></td>
                <td>{@render controls(task)}</td>
              </tr>
              {#if selectedTask === task.id}
                <tr><td colspan="4">{@render form(task)}</td></tr>
              {/if}
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      {#each items as task (task.id)}
        <div class="entry">
          <div class="identity">{@render identity(task)}</div>
          <div class="latest">{@render latest(task)}</div>
          {@render schedules(task)}
          {@render controls(task)}
          {#if selectedTask === task.id}{@render form(task)}{/if}
        </div>
      {/each}
    {/if}
  {/snippet}
</SearchList>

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
    display: grid; grid-template-columns: 1fr 1.2fr 1.2fr 14rem; grid-template-areas: "task latest schedule run";
    gap: .75rem; padding: .875rem 1rem;
  }
  .identity { grid-area: task; }
  .latest { grid-area: latest; }
  .identity, .latest { min-width: 0; overflow-wrap: anywhere; }
  .task-actions {
    grid-area: run; display: flex; align-items: center; justify-content: space-between;
    gap: .75rem; font-size: .875rem; white-space: nowrap;
  }
  .task-actions :global(button) { padding: .35rem .5rem; }
  .task-run-form { grid-column: 1 / -1; min-width: 0; }
  .task-run-form :global(form) { border: 0; padding: 0; }
  .feedback { overflow-wrap: anywhere; }
  .feedback .run-id { white-space: nowrap; font-weight: 650; }
  table { min-width: 52rem; font-size: .875rem; }
  th, td { padding: .4rem .65rem; vertical-align: middle; }
  td:first-child { width: 22%; }
  td:last-child { width: 1%; }
  .schedule-cell { display: grid; grid-template-areas: "schedule"; gap: .4rem; }
  .schedule-cell :global(.rule) { grid-template-columns: 1fr auto; }
  .schedule-cell :global(.rule code) { grid-column: 1 / -1; grid-row: 2; }
  @media (max-width: 62rem) {
    .entry { grid-template-columns: 1fr 1fr; grid-template-areas: "task latest" "schedule run"; }
    .task-actions { justify-self: end; }
  }
  @media (max-width: 38rem) {
    .entry { grid-template-columns: 1fr; grid-template-areas: "task" "latest" "schedule" "run"; }
    .entry .task-actions { justify-self: stretch; flex-wrap: wrap; }
  }
</style>
