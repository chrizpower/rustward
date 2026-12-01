<script lang="ts">
  import { onMount } from 'svelte';
  import { api, control, type StreamName } from './api';
  import ActionButton from './ActionButton.svelte';
  import { href, label, type Actions } from './view';

  let { id, actions }: { id: string; actions: Actions } = $props();
  const names: StreamName[] = ['stdout', 'stderr'];
  const streamLabels: Record<StreamName, string> = {
    stdout: 'Standard output',
    stderr: 'Standard error',
  };
  const limit = 262144;
  const stream = () => ({ offset: 0, decoder: new TextDecoder(), text: '', info: '' });
  let streams = $state({ stdout: stream(), stderr: stream() });
  let inputs = $state<string | null>(null);
  let failed = $state(false);
  let needsReview = $state(false);
  let result = $state('');
  let branch = $state<string>();
  let commit = $state<string>();
  let pythonVersion = $state<string>();
  let repositoryFailure = $state<string>();
  let phase = $state('Loading run');
  let pollError = false;
  let canCancel = $state(false);

  onMount(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const run = await api('output', {
          run_id: id, include_inputs: inputs === null, stdout: streams.stdout.offset, stderr: streams.stderr.offset,
        });
        if (!active) return;
        if (pollError) {
          actions.clearError();
          pollError = false;
        }
        const completed = run.state.phase === 'Completed';
        if (run.submitted_inputs !== null) inputs = run.submitted_inputs;
        branch = run.repository_branch;
        commit = run.record?.repository_commit;
        pythonVersion = run.record?.python_environment_version;
        repositoryFailure = run.record?.repository_failure;
        needsReview = run.record?.review_required ?? false;
        failed = run.state.result === 'Failure' || run.state.result === 'Timeout';
        phase = [label(run.state.phase), run.state.result, run.record?.review_required ? 'Review required' : null]
          .filter(Boolean).join(' · ');
        canCancel = !completed;
        let more = false;
        for (const name of names) {
          const output = streams[name];
          const chunk = run.streams[name];
          const evidence = run.record?.output_evidence?.[name];
          if (!chunk) {
            streams[name] = { ...stream(), info: evidence?.retained_bytes ? 'Output reclaimed' : 'No output available' };
            continue;
          }
          output.offset = chunk.next;
          more ||= chunk.more;
          const text = output.decoder.decode(new Uint8Array(chunk.bytes), { stream: !completed || chunk.more });
          const combined = output.text + text;
          output.text = combined.slice(-limit);
          output.info = [
            evidence?.truncated ? 'Output truncated' : null,
            combined.length > limit || output.offset > output.text.length + limit ? 'Showing recent output' : null,
          ].filter(Boolean).join(' · ');
        }
        timer = setTimeout(poll, more ? 40 : completed ? 3000 : 700);
      } catch (error) {
        if (!active) return;
        pollError = true;
        actions.showError(error);
        timer = setTimeout(poll, 1500);
      }
    }
    void poll();
    return () => { active = false; clearTimeout(timer); };
  });
</script>

<h1>Run details</h1>
<p class="muted run-id">{id}</p>
<p class="status" class:attention={needsReview} class:failure={failed} role="status">{phase}</p>
{#if branch}<p>Branch: <code>{branch}</code>{#if commit} · Commit: <code>{commit}</code>{/if}</p>{/if}
{#if pythonVersion}<p>Python environment version: <code>{pythonVersion}</code></p>{/if}
{#if repositoryFailure}<p>Repository preparation failed: {repositoryFailure}</p>{/if}
{#if needsReview}<a href={href('reviews')}>Open pending reviews</a>{/if}
<p class:visually-hidden={!result} role="status">{result}</p>
<div class="actions">
  {#if canCancel}
    <ActionButton {actions} destructive action={async () => {
      const reply = await control('cancel', { run_id: id });
      result = ({
        Recorded: 'Cancellation requested. Rustward is stopping the local processes.',
        Cancelled: 'Run cancelled.',
        AlreadyCancelled: 'The run was already cancelled.',
        AlreadyEnded: 'The run already ended.',
        NotActive: 'The run is no longer active.',
        NotFound: 'Rustward could not find the run.',
      } as Record<string, string>)[reply.status] ?? reply.status;
    }}>Cancel run</ActionButton>
  {/if}
</div>
{#if inputs !== null}
  <details class="panel">
    <summary>Submitted inputs</summary>
    <pre>{inputs}</pre>
  </details>
{/if}
<div class="output">
  {#each names as name}
    <div>
      <h2 id={'stream-' + name}>{streamLabels[name]}</h2>
      <p class="muted">{streams[name].info}</p>
      <!-- Keyboard users need to scroll retained output. -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <pre role="region" aria-labelledby={'stream-' + name} tabindex="0">{streams[name].text}</pre>
    </div>
  {/each}
</div>
