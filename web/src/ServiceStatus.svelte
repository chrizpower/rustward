<script lang="ts">
  import { onMount } from 'svelte';
  import { control, type ServiceStatus } from './api';
  import { poll } from './poll';
  import type { Actions } from './view';

  let { actions, status = $bindable(), version = $bindable('') }: {
    actions: Actions;
    status?: ServiceStatus;
    version?: string;
  } = $props();
  let unavailable = $state(false);
  let busy = $state(false);
  let request = 0;
  const reason = $derived(status?.dispatch_block === 'ReviewRequired' ? 'Review required' :
    status?.dispatch_block === 'LogCapacity' ? 'Not enough space for output' : '');

  const message = $derived(!status ? (unavailable ? 'Service unavailable' : 'Checking dispatch') :
    status.failed ? 'Service failed' : status.draining ? 'Draining' :
    status.paused ? 'Dispatch paused' : reason ? 'Dispatch blocked' : 'Dispatch on');
  const action = $derived(!status || status.failed || status.draining ? '' : status.paused ? 'Resume' : 'Pause');
  const scheduling = $derived(status?.scheduling_paused);
  const scheduleMessage = $derived(scheduling === undefined ? (unavailable || status?.failed ? 'Scheduling unavailable' : 'Checking scheduling') :
    scheduling ? 'Scheduling paused' : 'Scheduling on');
  const scheduleAction = $derived(!action || scheduling === undefined ? '' : scheduling ? 'Resume' : 'Pause');
  const icon = $derived(status?.failed || unavailable ? '!' : action === 'Resume' ? '▶' :
    action === 'Pause' || status?.draining ? 'Ⅱ' : '…');
  const dispatchStatus = $derived(message === 'Dispatch blocked' ? `${message}. ${reason}` : message);

  export async function refresh(signal?: AbortSignal) {
    const current = ++request;
    try {
      const latest = await control('service_status', {}, signal);
      if (signal?.aborted || request !== current) return;
      status = latest;
      version = latest.version;
      unavailable = false;
    } catch (error) {
      if (signal?.aborted || request !== current) return;
      status = undefined;
      unavailable = true;
      if (!signal) throw error;
    }
  }

  async function toggle(scope: 'dispatch' | 'scheduling') {
    if (busy || !(scope === 'dispatch' ? action : scheduleAction)) return;
    actions.clearError();
    busy = true;
    try {
      if (scope === 'dispatch') await control(action === 'Resume' ? 'resume' : 'pause', {});
      else await control(scheduling ? 'schedule_resume' : 'schedule_pause', {});
      await refresh();
    } catch (error) {
      actions.showError(error);
    } finally {
      busy = false;
    }
  }

  onMount(() => poll(async signal => {
    if (!busy) await refresh(signal);
  }));
</script>

<button id="service" class="service-control" type="button" disabled={!action} aria-disabled={busy || undefined}
  aria-label={action ? `${dispatchStatus}. ${action} dispatch` : dispatchStatus}
  aria-describedby={action ? 'dispatch-effect' : undefined}
  class:attention={status?.paused || status?.draining || !!reason} class:failure={status?.failed || unavailable}
  onclick={() => toggle('dispatch')}>
  {#if !action}<span aria-hidden="true">{icon}</span>{/if}
  <span>
    <span>{message}</span>
    {#if message === 'Dispatch blocked'} <span class="dispatch-reason">{reason}</span>{/if}
  </span>
  {#if action}<span class="service-action"><span aria-hidden="true">{icon}</span> {action}</span>{/if}
</button>
<span class="visually-hidden" role="status">{dispatchStatus}</span>
<span class="control-effect" id="dispatch-effect" hidden={!action}>{status?.paused
  ? 'Resume lets queued runs start if no other block applies.'
  : 'Pause keeps runs queued. Active runs continue.'}</span>

<button class="service-control" type="button" disabled={!scheduleAction} aria-disabled={busy || undefined}
  aria-label={scheduleAction ? `${scheduleMessage}. ${scheduleAction} all schedules` : scheduleMessage}
  aria-describedby={scheduleAction ? 'scheduling-effect' : undefined} class:attention={scheduling} class:failure={status?.failed || unavailable}
  onclick={() => toggle('scheduling')}>
  <span>{scheduleMessage}</span>
  {#if scheduleAction}<span class="service-action"><span aria-hidden="true">{scheduling ? '▶' : 'Ⅱ'}</span> {scheduleAction}</span>{/if}
</button>
<span class="visually-hidden" role="status">{scheduleMessage}</span>
<span class="control-effect" id="scheduling-effect" hidden={!scheduleAction}>{scheduling
  ? 'Resume does not replay skipped occurrences. Individual pauses stay in effect.'
  : 'Pause stops scheduled requests. Manual requests remain available. Queued runs can still start.'}</span>
