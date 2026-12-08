<script lang="ts">
  import { onDestroy } from 'svelte';
  import { api } from './api';

  let { id }: { id: string } = $props();
  let loading = $state(false);
  let failed = $state(false);
  let definition = $state<string>();
  const controller = new AbortController();

  async function load() {
    if (loading || definition !== undefined) return;
    loading = true;
    failed = false;
    try {
      definition = await api('run_task_definition', { run_id: id }, controller.signal);
    } catch {
      if (!controller.signal.aborted) failed = true;
    } finally {
      loading = false;
    }
  }

  onDestroy(() => controller.abort());
</script>

<details class="panel" ontoggle={event => { if (event.currentTarget.open) void load(); }}>
  <summary>Task definition at admission</summary>
  {#if definition !== undefined}
    <pre>{definition}</pre>
  {:else if failed}
    <p role="status">Could not load the task definition.</p>
    <button type="button" onclick={load}>Retry</button>
  {:else if loading}
    <p role="status">Loading task definition…</p>
  {/if}
</details>
