<script lang="ts">
  import type { RunInfo, StreamName } from './api';
  import type { OutputBuffer } from './output.svelte';

  let { run, streams }: { run: RunInfo; streams: Record<StreamName, OutputBuffer> } = $props();

  function launchAdvice(reason: string) {
    switch (reason) {
      case 'runtime_missing': return 'The runtime is missing. Check the selected runtime and its files.';
      case 'runtime_invalid': return 'The runtime is invalid. Check its manifest and limits.';
      case 'runtime_changed': return 'The runtime changed. Verify the selected files against the manifest.';
      case 'runtime_unsafe': return 'The runtime failed a safety check. Check file ownership and permissions.';
      case 'runtime_command': return 'Check that the runtime provides the configured program.';
      case 'work_directory': return 'Check the writable run directory, the output directory and their permissions.';
      case 'work_storage': return 'Check storage and permissions for the writable run directory.';
      default: return 'Check the launch failure in Details and the service logs.';
    }
  }

  function repositoryStage(stage?: string) {
    switch (stage) {
      case 'connect': return 'Repository preparation failed during connection';
      case 'cache': return 'Repository cache preparation failed';
      case 'fetch': return 'Repository fetch failed';
      case 'resolve': return 'Repository revision lookup failed';
      case 'checkout_create': return 'Rustward could not create the checkout';
      case 'checkout_write': return 'Rustward could not write the checkout';
      case 'manifest': return 'Checkout manifest preparation failed';
      case 'publish': return 'Checkout publication failed';
      case 'verify': return 'Checkout verification failed';
      case 'cleanup': return 'Checkout cleanup failed';
      default: return 'Repository preparation failed';
    }
  }

  function repositoryAdvice(reason: string, storage?: string) {
    const location = storage === 'cache' ? 'repository cache' : storage === 'checkout' ? 'checkout' : 'repository';
    switch (reason) {
      case 'no_space': return `No space is available for the ${location}. Check free space and available inodes.`;
      case 'quota': return `The ${location} exceeded a storage quota. Check the quota and current usage.`;
      case 'permission': return `Access was denied. Check permissions for the ${location}.`;
      case 'read_only': return `The file system is read-only. Check the mount for the ${location}.`;
      case 'io': return `Check the ${location} storage and system logs for I/O errors.`;
      case 'access': return 'Check repository access and the configured credentials.';
      case 'fetch': return 'Check the repository address and network access.';
      case 'missing_branch': return 'The branch is missing. Check the branch in the task definition.';
      case 'tree': return 'Check the selected directory, file types and checkout integrity.';
      case 'limit': return 'Check the repository size and file count against the checkout limits.';
      case 'storage': return 'Rustward recorded a storage error. The specific error is unavailable. Check free space and permissions.';
      case 'cancelled': return 'Repository preparation was cancelled. Check the service logs.';
      case 'timeout': return 'Repository preparation timed out. Check the connection and repository size.';
      default: return 'Check the repository failure in Details and the service logs.';
    }
  }

  function failure({ record, state }: RunInfo) {
    if (state.result === 'Timeout') {
      return ['Run timed out', 'The time limit starts at dispatch and includes preparation. Check the task timeout.'];
    }
    if (state.result === 'Interruption') {
      if (record?.stop_reason === 'storage') return ['Storage failure interrupted the run', 'Check storage for state and run output.'];
      if (record?.stop_reason === 'capture') return ['Output capture interrupted the run', 'Check storage for run output and read the service logs.'];
      if (record?.start_state === 'conflict') return ['Launch conflict', 'Check the existing systemd unit and verify any external work.'];
      if (record?.start_state === 'uncertain') return ['Launch status unknown', 'Check the systemd unit and verify any external work.'];
      return ['Run interrupted', 'Check the service logs and review external work before you run the task again.'];
    }
    const diagnostic = record?.repository_diagnostic;
    if (diagnostic || record?.repository_failure) {
      return [repositoryStage(diagnostic?.stage), repositoryAdvice(diagnostic?.reason ?? record?.repository_failure ?? '', diagnostic?.storage)];
    }
    if (record?.capture_setup_failure) {
      switch (record.capture_setup_failure) {
        case 'exists': return ['Output capture setup failed', 'Check for existing output files for this run.'];
        case 'resources': return ['Output capture setup failed', 'Check available system resources.'];
        default: return ['Output capture setup failed', 'Check storage and permissions for run output.'];
      }
    }
    if (record?.launch_failure) return ['Launch failed', launchAdvice(record.launch_failure)];
    if (record?.start_state === 'rejected') return ['Launch rejected', 'Check the service logs and systemd journal.'];
    if (record?.exit) {
      if ('Signal' in record.exit) return [`Process ended on signal ${record.exit.Signal}`, 'Check the systemd journal for this run.'];
      if (record.exit.Code !== 0) return [`Process exited with code ${record.exit.Code}`, 'Check the program documentation for this exit code.'];
    }
    return ['Run failed', 'The run record does not identify the cause. Check the service logs.'];
  }

  const [title, advice] = $derived(failure(run));
  const record = $derived(run.record);
  const cleanup = $derived(record?.repository_diagnostic?.cleanup);
  const output = $derived(record?.output_evidence);
  const empty = $derived(!streams.stdout.offset && !streams.stderr.offset);
</script>

<section aria-label="Run failure">
  <h2>{title}</h2>
  <p>{advice}</p>
  {#if cleanup === 'no_eligible'}
    <p>No checkouts were eligible for cleanup.</p>
  {:else if cleanup === 'insufficient'}
    <p>Cleanup did not free enough space.</p>
  {:else if cleanup === 'failed'}
    <p>Checkout cleanup failed. Check the service logs.</p>
  {/if}
  {#if cleanup === 'reclaimed' && record?.repository_diagnostic?.retried}
    <p>Rustward removed unused checkouts. The preparation retry also failed.</p>
  {/if}
  {#if record?.start_state === 'rejected'}
    <p>The program did not start.</p>
  {/if}
  {#if record?.output_failed || output?.synchronized === false}
    <p>Output capture failed. Output can be incomplete.</p>
  {/if}
  {#if output?.recovered}
    <p>Rustward recovered the output. The original byte counts are unknown.</p>
  {/if}
  {#if empty && run.state.phase === 'Completed'}
    {#if output && (output.stdout.retained_bytes || output.stderr.retained_bytes)}
      {#if record?.log_bytes === 0}
        <p>Rustward removed output to free space.</p>
      {:else}
        <p>Captured output is unavailable.</p>
      {/if}
    {:else if !record?.output_failed && record?.start_state !== 'rejected' && !output?.recovered}
      {#if output?.synchronized && output.stdout.observed_bytes === 0 && output.stderr.observed_bytes === 0}
        <p>Rustward observed no standard output or standard error.</p>
      {:else if !output}
        <p>No output is available. The run record has no capture details.</p>
      {/if}
    {/if}
  {/if}
  {#if output?.stdout.truncated || output?.stderr.truncated}
    <p>Rustward truncated output that exceeded the output limit per run.</p>
  {/if}
</section>

<style>
  section {
    margin-block: 1rem; padding: .75rem 1rem;
    background: var(--error-surface); color: var(--error);
    border-inline-start: .375rem solid currentColor;
  }
  h2 { margin: 0; font-size: 1.25rem; font-weight: 700; }
  p { margin: .25rem 0 0; color: var(--ink); }
</style>
