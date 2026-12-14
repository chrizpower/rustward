<script lang="ts">
  import Timestamp from './Timestamp.svelte';
  import type { RunInfo } from './api';
  import { duration } from './view';

  let { id, run }: { id: string; run: RunInfo } = $props();
  const end = $derived(run.state.phase === 'Completed' ? run.completed_ms : run.observed_ms);
  const queueEnd = $derived(run.state.phase === 'Queued' || run.state.result === 'Cancellation'
    ? run.dispatched_ms ?? end : run.dispatched_ms);
  const exit = $derived(run.record?.exit);
  const output = $derived(run.record?.output_evidence);
</script>

<div class="stats">
  <dl aria-label="Run statistics">
    <div><dt>Duration</dt><dd>{duration(run.dispatched_ms, end)}</dd></div>
    <div><dt>Queue time</dt><dd>{duration(run.admitted_ms, queueEnd)}</dd></div>
    {#if exit}
      {#if 'Code' in exit}
        <div><dt>Exit code</dt><dd>{exit.Code}</dd></div>
      {:else}
        <div><dt>Signal</dt><dd>{exit.Signal}</dd></div>
      {/if}
    {/if}
    {#if output}
      <div><dt>Captured output</dt><dd>{(output.stdout.retained_bytes + output.stderr.retained_bytes).toLocaleString('en-US')} B</dd></div>
    {/if}
  </dl>
  <details>
    <summary>Details</summary>
    <dl>
      <dt>Run ID</dt><dd>{id}</dd>
      {#if run.repository_branch}<dt>Branch</dt><dd>{run.repository_branch}</dd>{/if}
      {#if run.record?.repository_commit}<dt>Commit</dt><dd>{run.record.repository_commit}</dd>{/if}
      {#if run.record?.python_environment_version}
        <dt>Python environment version</dt><dd>{run.record.python_environment_version}</dd>
      {/if}
      <dt>Admitted</dt><dd><Timestamp ms={run.admitted_ms} /></dd>
      {#if run.dispatched_ms != null}<dt>Dispatched</dt><dd><Timestamp ms={run.dispatched_ms} /></dd>{/if}
      {#if run.completed_ms != null}<dt>Completed</dt><dd><Timestamp ms={run.completed_ms} /></dd>{/if}
      {#if output}
        <dt>Standard output captured</dt><dd>{output.stdout.retained_bytes.toLocaleString('en-US')} B</dd>
        <dt>Standard error captured</dt><dd>{output.stderr.retained_bytes.toLocaleString('en-US')} B</dd>
      {/if}
    </dl>
    <p class="muted">Duration starts at dispatch and includes setup and cleanup.</p>
  </details>
</div>

<style>
  .stats { position: relative; font-size: .875rem; }
  .stats > dl { display: flex; flex-wrap: wrap; gap: .5rem 2rem; padding-inline-end: 10rem; }
  dl, dd { margin: 0; }
  dt { color: var(--muted); }
  dd { font-family: ui-monospace, monospace; overflow-wrap: anywhere; }
  .stats > dl dd { font-size: 1rem; font-weight: 650; }
  summary { position: absolute; inset: .25rem 0 auto auto; cursor: pointer; font-weight: 650; padding-block: .375rem; }
  details[open] { background: var(--surface); border: 1px solid var(--frame); padding: .75rem 1rem; margin-top: .75rem; }
  details dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: .35rem 1rem; }
  p { margin: .75rem 0 0; }
  @media (max-width: 40rem) {
    .stats > dl { display: grid; grid-template-columns: 1fr 1fr; gap: .5rem; padding: 0; }
    summary { position: static; }
    details { margin-top: .75rem; }
    details dl { display: block; margin-top: .5rem; }
    details dd { margin-bottom: .5rem; }
  }
</style>
