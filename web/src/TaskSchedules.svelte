<script lang="ts">
  import ActionButton from './ActionButton.svelte';
  import PagedList from './PagedList.svelte';
  import Timestamp from './Timestamp.svelte';
  import { api, control, type TaskCard } from './api';
  import { href, type Actions } from './view';

  let { task, paused, actions, reload }: {
    task: TaskCard;
    paused?: boolean;
    actions: Actions;
    reload: () => Promise<void>;
  } = $props();
  let expanded = $state(false);
  let list = $state<{ reload(): Promise<void> }>();
  const id = $props.id();
  const stats = $derived(task.schedules);
  const count = $derived(stats.count === 1 ? '1 schedule' : `${stats.enabled} of ${stats.count} schedules`);
  const message = $derived(!stats.enabled ? (stats.count === 1 ? 'Schedule paused' : 'All schedules paused') :
    paused === undefined ? 'Scheduling status unavailable' : paused ? 'Paused globally' : `${count} active`);

  async function toggle(scheduleId: string, resume: boolean) {
    await control(resume ? 'schedule_resume' : 'schedule_pause', { schedule_id: scheduleId });
    await Promise.all([reload(), list?.reload()]);
  }
</script>

{#snippet calendar()}
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <path d="M3 5h18v16H3zM7 3v5m10-5v5M3 11h18" />
    <path d={stats.count ? 'M8 15h2m4 0h2' : 'M9 16h6'} />
  </svg>
{/snippet}

<div class="schedule">
  {#if !stats.count}
    <span class="muted">{@render calendar()}No schedule</span>
  {:else}
    <button class={['summary', { attention: !stats.enabled || paused !== false }]}
      aria-expanded={expanded} aria-controls={id} aria-label={`${message} for ${task.id}`}
      onclick={() => expanded = !expanded}>
      {@render calendar()}{message}
      <svg class="chevron" viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
    </button>
    {#if paused}
      <small>{stats.enabled ? `${count} will resume` : 'Stays paused after global resume'}</small>
    {:else if paused === false && stats.enabled}
      <small>Next due <Timestamp ms={stats.next_ms} /></small>
    {/if}
  {/if}
</div>
{#if stats.count}
  <div class="rules" {id} hidden={!expanded}>
    {#if expanded}
      <p class="muted" id={id + '-effect'}>Pausing a schedule stops new requests from it. Queued runs can still start.</p>
      <PagedList {actions} bind:this={list} more="Show more schedules"
        load={(after: string | undefined, signal) => api('schedules', { task_id: task.id, after }, signal)}
        cursor={rule => rule.id}>
        {#snippet row(rule)}
          {const resume = $derived(rule.individually_paused)}
          {const label = $derived(resume ? 'Resume schedule' : 'Pause schedule')}
          <div class="rule">
            <a href={href('schedule', rule.id)}>{rule.id}</a>
            <code>{rule.cron} UTC</code>
            <ActionButton {actions} name={`${label} ${rule.id}`} describedBy={id + '-effect'}
              action={() => toggle(rule.id, resume)}>{label}</ActionButton>
          </div>
        {/snippet}
      </PagedList>
    {/if}
  </div>
{/if}

<style>
  .schedule { grid-area: schedule; min-width: 0; }
  .summary, .muted { display: inline-flex; align-items: center; gap: .4rem; font-size: .9375rem; }
  .summary { color: var(--blue); text-align: left; border: 0; padding: .125rem .3rem; margin-left: -.3rem; }
  .attention { background: var(--attention-surface); color: var(--attention-ink); }
  svg { width: 1.125rem; height: 1.125rem; flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; }
  .chevron { width: .875rem; }
  [aria-expanded=true] .chevron { transform: rotate(180deg); }
  small { display: block; margin-left: 1.525rem; color: var(--muted); font-size: .875rem; }
  .rules { grid-column: 1 / -1; border-top: 1px solid var(--line); padding-top: .5rem; min-width: 0; }
  .rule { display: grid; grid-template-columns: 40% 1fr auto; align-items: center; gap: .75rem; margin: .375rem 0; font-size: .875rem; }
  .rule code { overflow-wrap: anywhere; }
  @media (max-width: 47.5rem) {
    .rule { grid-template-columns: 1fr auto; }
    .rule code { grid-column: 1 / -1; grid-row: 2; }
  }
</style>
