<script lang="ts">
  import { onMount } from 'svelte';
  import { api, control, type StreamName } from './api';
  import { lineBreaks } from './output';
  import ActionButton from './ActionButton.svelte';
  import StandardOutput from './StandardOutput.svelte';
  import StandardError from './StandardError.svelte';
  import RunTaskDefinition from './RunTaskDefinition.svelte';
  import { cancellationMessage, href, label, type Actions } from './view';

  let { id, actions }: { id: string; actions: Actions } = $props();
  const names: StreamName[] = ['stdout', 'stderr'];
  const limit = 262144;
  const stream = () => ({ offset: 0, first: 1, dropped: 0, decoder: new TextDecoder(), text: '', info: '' });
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
          if (combined.length > limit) {
            output.dropped += combined.length - limit;
            output.first += lineBreaks(combined.slice(0, -limit));
          }
          output.text = combined.slice(-limit);
          output.info = [
            evidence?.truncated ? 'Output truncated' : null,
            output.dropped ? 'Showing recent output' : null,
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

<div class="actions run-heading">
  <h1>Run details</h1>
  <span class="muted run-id">{id}</span>
  <span class="status" class:attention={needsReview} class:failure={failed} role="status">{phase}</span>
  {#if canCancel}
    <ActionButton {actions} destructive action={async () => {
      const reply = await control('cancel', { run_id: id });
      result = cancellationMessage(reply.status);
    }}>Cancel run</ActionButton>
  {/if}
</div>
{#if branch}<p>Branch: <code>{branch}</code>{#if commit} · Commit: <code>{commit}</code>{/if}</p>{/if}
{#if pythonVersion}<p>Python environment version: <code>{pythonVersion}</code></p>{/if}
{#if repositoryFailure}<p>Repository preparation failed: {repositoryFailure}</p>{/if}
{#if needsReview}<a href={href('reviews')}>Open pending reviews</a>{/if}
<p class:visually-hidden={!result} role="status">{result}</p>
<div class="output">
  <StandardOutput {...streams.stdout} />
  <StandardError text={streams.stderr.text} info={streams.stderr.info} />
</div>
{#if inputs !== null}
  <RunTaskDefinition {id} />
  <details class="panel">
    <summary>Submitted inputs</summary>
    <pre>{inputs}</pre>
  </details>
{/if}

<style>
  .run-heading { margin-top: 0; }
  h1 { font-size: 2.25rem; margin: 0; }
  .status { background: var(--subtle); padding: .2rem .55rem; }
  .run-heading :global(button) { margin-inline-start: auto; }
  .output {
    display: flex;
    flex-direction: column;
    height: max(30rem, 100dvh - 12rem);
    margin-block: 1rem;
    background: var(--surface);
    border: 2px solid var(--frame);
  }
</style>
