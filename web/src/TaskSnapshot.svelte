<script lang="ts">
  import { onDestroy } from 'svelte';
  import { api } from './api';

  let { id }: { id: string } = $props();
  let loading = $state(false);
  let failed = $state(false);
  let snapshot = $state<string>();
  const controller = new AbortController();

  async function load() {
    if (loading || snapshot !== undefined) return;
    loading = true;
    failed = false;
    try {
      snapshot = await api('run_task_definition', { run_id: id }, controller.signal);
    } catch {
      if (!controller.signal.aborted) failed = true;
    } finally {
      loading = false;
    }
  }

  onDestroy(() => controller.abort());
</script>

<details class="panel" ontoggle={event => { if (event.currentTarget.open) void load(); }}>
  <summary>Task snapshot</summary>
  {#if snapshot !== undefined}
    <pre>{snapshot}</pre>
  {:else if failed}
    <p role="status">Could not load the task snapshot.</p>
    <button type="button" onclick={load}>Retry loading</button>
  {:else if loading}
    <p role="status">Loading task snapshot…</p>
  {/if}
</details>
