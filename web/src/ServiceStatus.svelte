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
    status?.dispatch_block === 'LogCapacity' ? 'Log capacity' : '');

  const message = $derived(!status ? (unavailable ? 'Service unavailable' : 'Checking dispatch') :
    status.failed ? 'Service failed' : status.draining ? 'Draining' :
    status.paused ? 'Dispatch paused' : reason ? 'Dispatch blocked' : 'Dispatch enabled');
  const action = $derived(!status || status.failed || status.draining ? '' : status.paused ? 'Resume' : 'Pause');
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

  async function toggleDispatch() {
    if (!action || busy) return;
    actions.clearError();
    busy = true;
    try {
      await control(action === 'Resume' ? 'resume' : 'pause', {});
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

<button id="service" type="button" disabled={!action} aria-disabled={busy || undefined}
  aria-label={action ? `${dispatchStatus}. ${action} dispatch` : dispatchStatus}
  aria-describedby={action ? 'dispatch-effect' : undefined}
  class:attention={status?.paused || status?.draining || !!reason} class:failure={status?.failed || unavailable}
  onclick={toggleDispatch}>
  <span aria-hidden="true">{icon}</span>
  <span>
    <span>{message}</span>
    {#if message === 'Dispatch blocked'} <span class="dispatch-reason">{reason}</span>{/if}
  </span>
  {#if action}<span class="dispatch-action">{action}</span>{/if}
</button>
<span class="visually-hidden" role="status">{dispatchStatus}</span>
<span class="visually-hidden" id="dispatch-effect">{status?.paused
  ? 'Queued runs can start when dispatch resumes. Other dispatch blocks still apply.'
  : 'Pausing keeps queued runs waiting. Active runs continue.'}</span>
