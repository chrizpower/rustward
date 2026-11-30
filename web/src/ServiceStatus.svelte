<script lang="ts">
  import { onMount } from 'svelte';
  import { control, type ServiceStatus } from './api';
  import { poll } from './poll';

  let { status = $bindable(), version = $bindable('') }: {
    status?: ServiceStatus;
    version?: string;
  } = $props();
  let unavailable = $state(false);
  let request = 0;
  const reason = $derived(status?.dispatch_block === 'ReviewRequired' ? 'Review required' :
    status?.dispatch_block === 'LogCapacity' ? 'Log capacity' : '');

  const message = $derived(!status ? (unavailable ? 'Service unavailable' : 'Checking dispatch') :
    status.failed ? 'Service failed' : status.draining ? 'Draining' :
    status.paused ? 'Dispatch paused' : reason ? 'Dispatch blocked' : 'Dispatch enabled');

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

  onMount(() => poll(refresh));
</script>

<div id="service" role="status" class:attention={status?.paused || status?.draining || !!reason}
  class:failure={status?.failed || unavailable}>
  <span aria-hidden="true">{status?.failed || unavailable ? '!' : status?.paused || status?.draining ? 'Ⅱ' : reason ? '!' : status ? '▶' : '…'}</span>
  <span>{message}{#if message === 'Dispatch blocked'} <span class="dispatch-reason">{reason}</span>{/if}</span>
</div>
