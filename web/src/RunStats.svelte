<script lang="ts">
  import Timestamp from './Timestamp.svelte';
  import type { CleanupReason, RunInfo } from './api';
  import { duration } from './view';

  let { id, run }: { id: string; run: RunInfo } = $props();
  const cleanup = $derived(run.state.phase === 'CleaningUp' ? run.cleanup : null);
  const waitingFor: Record<CleanupReason, string> = {
    preparation: 'Run preparation to finish',
    observation: 'Confirmation of the execution state',
    unit_exit: 'The main process to exit',
    local_processes: 'Local processes to stop',
    unit_stop: 'Local cleanup after program exit',
    local_cleanup: 'Confirmation of local cleanup',
    unit_release: 'Release of local resources',
    output_capture: 'Output capture to finish',
    output_recovery: 'Output recovery to finish',
  };
  const end = $derived(run.state.phase === 'Completed' ? run.completed_ms : run.observed_ms);
  const queueEnd = $derived(run.state.phase === 'Queued' || run.state.result === 'Cancellation'
    ? run.dispatched_ms ?? end : run.dispatched_ms);
  const record = $derived(run.record);
  const diagnostic = $derived(record?.repository_diagnostic);
  const yesNo = (value?: boolean | null) => value == null ? 'Unknown' : value ? 'Yes' : 'No';
  const bytes = (value?: number | null) => value == null ? 'Unknown' : value.toLocaleString('en-US') + ' B';
  const exit = $derived(run.record?.exit);
  const output = $derived(run.record?.output_evidence);
</script>

<div class="stats">
  <dl aria-label="Run statistics">
    <div><dt>Duration</dt><dd>{duration(run.dispatched_ms, end)}</dd></div>
    <div><dt>Queue time</dt><dd>{duration(run.admitted_ms, queueEnd)}</dd></div>
    {#if cleanup}
      <div><dt>Waiting for</dt><dd>{waitingFor[cleanup.reason] ?? 'Unknown'}</dd></div>
      <div>
        <dt>{cleanup.recovered ? 'Cleanup time since recovery' : 'Cleanup time'}</dt>
        <dd>{duration(0, cleanup.elapsed_ms)}</dd>
      </div>
    {/if}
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
      {#if record}
        {#if record.supervisor}<dt>Supervisor</dt><dd>{record.supervisor}</dd>{/if}
        <dt>Launch state</dt><dd>{record.start_state}</dd>
        {#if record.launch_failure}<dt>Launch failure</dt><dd>{record.launch_failure}</dd>{/if}
        {#if record.repository_failure}<dt>Repository failure</dt><dd>{record.repository_failure}</dd>{/if}
        {#if diagnostic}
          <dt>Repository stage</dt><dd>{diagnostic.stage}</dd>
          <dt>Repository reason</dt><dd>{diagnostic.reason}</dd>
          {#if diagnostic.storage}<dt>Storage</dt><dd>{diagnostic.storage}</dd>{/if}
          {#if diagnostic.errno}<dt>System error</dt><dd>{diagnostic.errno}</dd>{/if}
          {#if diagnostic.cleanup}<dt>Checkout cleanup</dt><dd>{diagnostic.cleanup}</dd>{/if}
          {#if diagnostic.cleanup && diagnostic.reclaimed_bytes != null}
            <dt>Space reclaimed</dt><dd>{bytes(diagnostic.reclaimed_bytes)}</dd>
          {/if}
          {#if diagnostic.retried != null}<dt>Preparation retry</dt><dd>{yesNo(diagnostic.retried)}</dd>{/if}
        {/if}
        {#if record.capture_setup_failure}<dt>Capture setup failure</dt><dd>{record.capture_setup_failure}</dd>{/if}
        {#if record.stop_reason}<dt>Stop reason</dt><dd>{record.stop_reason}</dd>{/if}
        {#if exit}
          {#if 'Code' in exit}<dt>Exit code</dt><dd>{exit.Code}</dd>
          {:else}<dt>Signal</dt><dd>{exit.Signal}</dd>{/if}
        {/if}
        <dt>Local cleanup confirmed</dt><dd>{yesNo(record.cleanup_confirmed)}</dd>
        <dt>Review required</dt><dd>{yesNo(record.review_required)}</dd>
        <dt>Output failed</dt><dd>{yesNo(record.output_failed)}</dd>
        <dt>{run.state.phase === 'Completed' ? 'Retained output' : 'Output reservation'}</dt><dd>{bytes(record.log_bytes)}</dd>
      {/if}
      {#if output}
        <dt>Output synchronized</dt><dd>{yesNo(output.synchronized)}</dd>
        <dt>Output recovered</dt><dd>{yesNo(output.recovered)}</dd>
        {#each ['stdout', 'stderr'] as const as stream}
          {const name = $derived(stream === 'stdout' ? 'Standard output' : 'Standard error')}
          <dt>{name} captured</dt><dd>{bytes(output[stream].retained_bytes)}</dd>
          <dt>{name} observed</dt><dd>{bytes(output[stream].observed_bytes)}</dd>
          <dt>{name} truncated</dt><dd>{yesNo(output[stream].truncated)}</dd>
        {/each}
      {/if}
    </dl>
    <p class="muted">Duration starts at dispatch and includes preparation and cleanup.</p>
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
