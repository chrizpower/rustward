<script lang="ts">
  import Timestamp from './Timestamp.svelte';
  import { onMount } from 'svelte';
  import ActionButton from './ActionButton.svelte';
  import PagedList from './PagedList.svelte';
  import { control, type Gap, type Occurrence, type ScheduleHistory } from './api';
  import { poll } from './poll';
  import { errorMessage, href, label, type Actions } from './view';

  let { id, actions, updated }: { id: string; actions: Actions; updated: (message: string) => void } = $props();
  let history = $state<ScheduleHistory>();
  let refreshError = $state('');

  function decisionText(decision: string) {
    switch (decision) {
      case 'admitted': return 'Request accepted';
      case 'paused': return 'Skipped. Scheduling was paused.';
      case 'admission_closed': return 'Skipped. Admission was closed.';
      case 'schedule_queued': return 'Skipped. A run for this schedule was already queued.';
      case 'queue_full': return 'Skipped. The queue was full.';
      case 'too_large': return 'Skipped. The request exceeded the size limit.';
      default: return label(decision);
    }
  }

  onMount(() => poll(async signal => {
    try {
      const latest = await control('schedule_history', { schedule_id: id }, signal);
      if (signal.aborted) return;
      history = latest;
      refreshError = '';
    } catch (error) {
      if (!signal.aborted) refreshError = errorMessage(error);
    }
  }));
</script>

{#if refreshError}<p class="notice" role="status">Could not refresh. {refreshError}</p>{/if}
{#if history}
  {const paused = $derived(history.paused)}
  <h1>{id}</h1>
  {#if history.active}
  <div class="actions">
    <ActionButton {actions} describedBy="schedule-effect" primary action={async () => {
      await control(paused ? 'schedule_resume' : 'schedule_pause', { schedule_id: id });
      updated(paused ? 'Schedule resumed.' : 'Schedule paused.');
    }}>{paused ? 'Resume schedule' : 'Pause schedule'}</ActionButton>
    {#if history.global_paused}<span>All schedules paused</span>{/if}
  </div>
  <p id="schedule-effect" class="muted">Pausing this schedule stops new requests from it. Queued runs can still start.</p>
  {:else}
    <p class="notice">This schedule has been removed. Its history is available below.</p>
  {/if}
  <h2>Occurrences</h2>
  <PagedList {actions} more="Show more occurrences"
    cursor={(occurrence: Occurrence) => occurrence.due_ms}
    load={async (after_due_ms, signal) => (await control('schedule_history', { schedule_id: id, after_due_ms }, signal)).occurrences}>
    {#snippet row(occurrence)}
      <div class="entry">
        <Timestamp ms={occurrence.due_ms} />
        <span>{decisionText(occurrence.decision)}</span>
        {#if occurrence.run_id}<a class="run-id" href={href('run', occurrence.run_id)}>Run #{occurrence.run_number}</a>{/if}
      </div>
    {/snippet}
  </PagedList>
  <h2>Schedule gaps</h2>
  <PagedList {actions} more="Show more gaps"
    cursor={(gap: Gap) => gap.id}
    load={async (after_gap_id, signal) => (await control('schedule_history', { schedule_id: id, after_gap_id }, signal)).gaps}>
    {#snippet row(gap)}
      <div class="entry">
        <span><Timestamp ms={gap.after_ms} /> to <Timestamp ms={gap.through_ms} /></span>
        <span class="status attention">{label(gap.reason)}</span>
        <span>
          {#if gap.missed_count == null}
            Missed occurrences unknown
          {:else}
            {gap.missed_count} missed {gap.missed_count === 1 ? 'occurrence' : 'occurrences'}
          {/if}
        </span>
      </div>
    {/snippet}
  </PagedList>
{:else}
  <h1>Schedule details</h1>
{/if}
