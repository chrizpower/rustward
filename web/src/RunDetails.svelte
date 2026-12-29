<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, control, type RunInfo, type StreamName } from './api';
  import { OutputBuffer } from './output.svelte';
  import ActionButton from './ActionButton.svelte';
  import StandardOutput from './StandardOutput.svelte';
  import StandardError from './StandardError.svelte';
  import RunFailure from './RunFailure.svelte';
  import RunStats from './RunStats.svelte';
  import TaskSnapshot from './TaskSnapshot.svelte';
  import { cancellationMessage, href, label, type Actions } from './view';

  let { id, actions }: { id: string; actions: Actions } = $props();
  const names: StreamName[] = ['stdout', 'stderr'];
  let streams = $state({ stdout: new OutputBuffer(), stderr: new OutputBuffer() });
  let inputs = $state<string | null>(null);
  let failed = $state(false);
  let needsReview = $state(false);
  let cancelFeedback = $state('');
  let info = $state.raw<RunInfo>();
  let runStatus = $state('Loading run');
  let pollError = false;
  let unavailable = $state(false);
  let canCancel = $state(false);

  onMount(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const { streams: chunks, submitted_inputs, ...run } = await api('output', {
          stdout_tail: !streams.stdout.offset, stdout_history: streams.stdout.history,
          run_id: id, include_inputs: inputs === null, stdout: streams.stdout.offset, stderr: streams.stderr.offset,
        });
        if (!active) return;
        if (pollError) {
          actions.clearError();
          pollError = false;
        }
        const completed = run.state.phase === 'Completed';
        if (submitted_inputs !== null) inputs = submitted_inputs;
        info = run;
        needsReview = run.record?.review_required ?? false;
        failed = run.state.result === 'Failure' || run.state.result === 'Timeout' || run.state.result === 'Interruption';
        runStatus = [label(run.state.phase), run.state.result, run.record?.review_required ? 'Review required' : null]
          .filter(Boolean).join(' · ');
        canCancel = !completed;
        let more = false;
        for (const name of names) {
          const output = streams[name];
          const chunk = chunks[name];
          const evidence = run.record?.output_evidence?.[name];
          if (!chunk) {
            if (output.offset) streams[name] = new OutputBuffer();
            streams[name].info = completed && evidence?.retained_bytes && run.record?.log_bytes === 0 ? 'Output removed to free space' : 'No output available';
            continue;
          }
          if (chunk.next < output.offset) {
            streams[name] = new OutputBuffer();
            more = true;
            continue;
          }
          const updated = output.append(chunk, completed);
          updated.info = evidence?.truncated ? 'Output truncated' : '';
          streams[name] = updated;
          more ||= updated.loading;
        }
        timer = setTimeout(poll, more ? 0 : completed ? 3000 : 700);
      } catch (error) {
        if (!active) return;
        if (error instanceof ApiError && error.serviceError && error.message === 'InvalidInputs') {
          if (pollError) actions.clearError();
          unavailable = true;
          return;
        }
        pollError = true;
        actions.showError(error);
        timer = setTimeout(poll, 1500);
      }
    }
    void poll();
    return () => { active = false; clearTimeout(timer); };
  });
</script>

{#if unavailable}
  <h1>Run unavailable</h1>
  <p role="status">The run ID is unknown or the run is no longer in retained history.</p>
  <a href={href('runs')}>Search run history</a>
{:else}
  <div class="actions run-heading">
    <h1>{#if info}Run <code>#{info.run_number}</code>{:else}Run details{/if}</h1>
    {#if info}<code class="run-id">{info.task_id}</code>{/if}
    <span class={['status', { attention: needsReview, failure: failed }]} role="status">{runStatus}</span>
    {#if canCancel}
      <ActionButton {actions} destructive action={async () => {
        const reply = await control('cancel', { run_id: id });
        cancelFeedback = cancellationMessage(reply.status);
      }}>Cancel run</ActionButton>
    {/if}
  </div>
  {#if info}<RunStats {id} run={info} />{/if}
  {#if failed && info}<RunFailure run={info} {streams} />{/if}
  {#if needsReview}<a href={href('reviews')}>Review external work</a>{/if}
  <p class={{ 'visually-hidden': !cancelFeedback }} role="status">{cancelFeedback}</p>
  <div class="output">
    <StandardOutput output={streams.stdout} number={info?.run_number} />
    <StandardError {failed} output={streams.stderr} number={info?.run_number} />
  </div>
  {#if inputs !== null}
    <TaskSnapshot {id} />
    <details class="panel">
      <summary>Submitted inputs</summary>
      <pre>{inputs}</pre>
    </details>
  {/if}
{/if}

<style>
  .run-heading { margin-top: 0; }
  h1 { font-size: 2.25rem; margin: 0; }
  .status { background: var(--subtle); padding: .2rem .55rem; }
  .run-heading :global(button) { margin-inline-start: auto; }
  .output {
    display: flex;
    flex-direction: column;
    height: max(30rem, 100dvh - 15rem);
    margin-block: 1rem;
    background: var(--surface);
    border: 2px solid var(--frame);
  }
</style>
