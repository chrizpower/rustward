<script lang="ts">
  import Timestamp from './Timestamp.svelte';
  import { onMount, tick } from 'svelte';
  import SearchList from './SearchList.svelte';
  import SortHeading from './SortHeading.svelte';
  import { control, type ServiceStatus as Status } from './api';
  import PagedList from './PagedList.svelte';
  import ReviewPanel from './ReviewPanel.svelte';
  import RunTable from './RunTable.svelte';
  import RunDetails from './RunDetails.svelte';
  import ScheduleDetails from './ScheduleDetails.svelte';
  import ServiceStatus from './ServiceStatus.svelte';
  import ThemeControl from './ThemeControl.svelte';
  import TaskDefinition from './TaskDefinition.svelte';
  import TaskOverview from './TaskOverview.svelte';
  import { errorMessage, href, label, type Actions } from './view';

  const navigation = [
    { id: 'tasks', label: 'Tasks' },
    { id: 'runs', label: 'Runs' },
    { id: 'queue', label: 'Queue' },
    { id: 'schedules', label: 'Schedules' },
    { id: 'reviews', label: 'Review' },
  ];
  let section = $state('');
  let id = $state('');
  let version = $state(0);
  let error = $state('');
  let serviceStatus = $state<Status>();
  let serviceVersion = $state('');
  const sourceCommit = $derived(/\.g([0-9a-f]{40})(?:\+|$)/.exec(serviceVersion)?.[1]);
  let feedback = $state('');
  let main: HTMLElement;
  let admittedRun: string | undefined;
  let service: ReturnType<typeof ServiceStatus>;
  const serviceActions: Actions = {
    clearError: () => { error = ''; },
    showError: issue => { error = errorMessage(issue); },
  };
  const activeSection = $derived(section === 'task' ? 'tasks' : section === 'run' ? 'runs' :
    section === 'schedule' ? 'schedules' : section);

  function render() {
    version++;
    error = '';
    try {
      [section, id = ''] = (location.hash.slice(1).split('?')[0] || 'tasks').split('/').map(decodeURIComponent);
      if (section === 'task-definition') {
        section = 'task';
        history.replaceState(history.state, '', href(section, id));
      }
      if (section === 'runs' && id === 'queued') {
        section = 'queue';
        id = '';
        history.replaceState(history.state, '', href('queue'));
      }
    } catch (issue) {
      section = '';
      serviceActions.showError(issue);
    }
  }

  function navigate() {
    render();
    if (section !== 'run' || id !== admittedRun) feedback = '';
    admittedRun = undefined;
    main.focus();
  }

  function finish(at: number, message: string) {
    if (at !== version) return;
    feedback = message;
    render();
    void tick().then(() => main.focus());
  }

  function viewActions(at: number): Actions {
    return {
      clearError: () => { if (at === version) serviceActions.clearError(); },
      showError: issue => { if (at === version) serviceActions.showError(issue); },
    };
  }

  onMount(() => {
    render();
    window.addEventListener('hashchange', navigate);
    return () => window.removeEventListener('hashchange', navigate);
  });
</script>

<a class="skip-link" href="#content" onclick={event => {
  event.preventDefault();
  main.focus();
}}>Skip to content</a>
<header class="top">
  <div class="top-navigation">
    <a class="brand" href="#tasks">Rustward</a>
    <nav aria-label="Console">
      {#each navigation as item}
        <a href={href(item.id)} aria-current={activeSection === item.id ? 'page' : undefined}>{item.label}</a>
      {/each}
    </nav>
    <div class="top-controls">
      <ServiceStatus actions={serviceActions} bind:this={service} bind:status={serviceStatus} bind:version={serviceVersion} />
      <ThemeControl />
    </div>
  </div>
</header>
<main id="content" tabindex="-1" bind:this={main}>
  <div class={['feedback', { 'visually-hidden': !feedback }]} role="status">{feedback}</div>
  <div id="error" role="alert" class={{ 'visually-hidden': !error }}>{error}</div>
  <section aria-label="Current view">
    {#key version}
      {const at = $derived(version)}
      {const actions = $derived(viewActions(at))}
      {#if section === 'task'}
        <TaskDefinition {id} {actions} openRun={run => {
          if (at !== version) return;
          if (run.status === 'history_removed') {
            feedback = 'Request accepted. The run has expired from history.';
            return;
          }
          admittedRun = run.run_id;
          feedback = 'Request accepted.';
          location.hash = href('run', run.run_id);
        }} />
      {:else if section === 'runs' || section === 'queue'}
        {const queued = $derived(section === 'queue')}
        <div class="page-heading">
          <h1>{queued ? 'Queue' : 'Runs'}</h1>
          {#if !queued}
            <a class="button primary" href={href('tasks')}>Choose task</a>
          {/if}
        </div>
        {#if serviceStatus?.paused}
          <p class="notice"><strong>Dispatch paused.</strong> Queued runs will wait. {#if queued}Active runs continue.{/if}</p>
        {/if}
        <SearchList kind={queued ? 'queue' : 'runs'}>
          {#snippet list(runs, compact, sort)}
            <RunTable {runs} {queued} {sort} name={queued ? 'Queued runs' : 'Run history'} />
          {/snippet}
        </SearchList>
      {:else if section === 'run'}
        <RunDetails {id} {actions} />
      {:else if section === 'schedules'}
        <h1>Schedules</h1>
        {#if serviceStatus?.scheduling_paused}
          <p class="notice">Scheduling paused. Resume scheduling in the header to allow new scheduled requests.</p>
        {/if}
        <SearchList kind="schedules">
          {#snippet list(schedules, compact, sort)}
            <!-- Keyboard users need to focus the scroll region at narrow widths. -->
            <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
            <div class="table-frame" role="region" aria-label="Schedule list" tabindex="0">
              <table aria-label="Schedules">
                <thead>
                  <tr><SortHeading {sort} field="id" title="Schedule" /><SortHeading {sort} field="task" title="Task" /><th scope="col">State</th>
                    <SortHeading {sort} field="last" title="Last occurrence" /><SortHeading {sort} field="next" title="Next due" /></tr>
                </thead>
                <tbody>
                  {#each schedules as schedule (schedule.id)}
                    <tr>
                      <td><a href={href('schedule', schedule.id)}>{schedule.id}</a>
                        <code class="table-secondary">{schedule.cron} UTC</code></td>
                      <td><a href={href('task', schedule.task_id)}>{schedule.task_id}</a></td>
                      <td>
                        <span class={['status', { attention: schedule.paused }]}>
                          {schedule.individually_paused ? 'Paused' : schedule.paused ? 'Paused globally' : 'Enabled'}
                        </span>
                        {#if schedule.skipped}<span class="table-secondary">Skipped in last 7 days</span>{/if}
                        {#if schedule.gap}<span class="table-secondary">Gap in last 7 days</span>{/if}
                      </td>
                      <td><Timestamp ms={schedule.last_ms} /></td>
                      <td><Timestamp ms={schedule.next_ms} /></td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/snippet}
        </SearchList>
      {:else if section === 'schedule'}
        <ScheduleDetails {id} {actions} updated={message => finish(at, message)} />
      {:else if section === 'reviews'}
        <h1>Review external work</h1>
        <PagedList {actions} empty="No pending reviews." more="Show more reviews" pageSize={10}
          load={(after: string | undefined, signal) => control('reviews', { after: after ?? null }, signal)} cursor={review => review.run_id}>
          {#snippet row(review)}
            {#key review.evidence_version}
              <ReviewPanel {review} {actions} acknowledged={async () => {
                finish(at, 'Review acknowledged.');
                await service.refresh().catch(serviceActions.showError);
              }} />
            {/key}
          {/snippet}
        </PagedList>
      {:else if section === 'tasks'}
        <TaskOverview {actions} status={serviceStatus} />
      {:else}
        <h1>View unavailable</h1>
        <a href={href('tasks')}>Return to tasks</a>
      {/if}
    {/key}
  </section>
</main>
{#if serviceVersion}
  <footer class="console-footer">
    Version {#if sourceCommit}
      <a href={`https://github.com/chrizpower/rustward/commit/${sourceCommit}`}>{serviceVersion}</a>
    {:else}{serviceVersion}{/if}
  </footer>
{/if}
