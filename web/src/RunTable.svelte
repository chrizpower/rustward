<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { RunRow } from './api';
  import { duration, href, label, utc } from './view';

  let { runs, name, queued = false, runAction }: {
    runs: RunRow[];
    name: string;
    queued?: boolean;
    runAction?: Snippet<[RunRow]>;
  } = $props();
</script>

<!-- Children can overflow at narrow widths. Keyboard users need to focus the scroll region. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="table-frame" role="region" aria-label={name} tabindex="0">
  <table aria-label={name}>
    <thead>
      <tr><th scope="col">Run</th><th scope="col">Task</th><th scope="col">State</th>
        <th scope="col">{queued ? 'Queue time' : 'Duration'}</th><th scope="col">Trigger</th><th scope="col">Latest event (UTC)</th>
        {#if runAction}<th scope="col">Actions</th>{/if}</tr>
    </thead>
    <tbody>
      {#each runs as run (run.run_id)}
        {@const event = run.completed_ms ?? run.dispatched_ms ?? run.admitted_ms ?? run.due_ms}
        {@const end = run.phase === 'completed' ? run.completed_ms : run.observed_ms}
        <tr>
          <td><a href={href('run', run.run_id)} aria-label={`View run #${run.run_number}`}>
            <code>#{run.run_number}</code>
          </a></td>
          <td>
            {#if run.task_definition_available}
              <a href={href('task', run.task_id)}>{run.task_id}</a>
            {:else}
              {run.task_id}
            {/if}
            {#if run.phase === 'queued'}
              {#if run.repository_branch}<span class="table-secondary">Branch: <code>{run.repository_branch}</code></span>{/if}
              <span class="table-secondary">Runtime: <code>{run.runtime_id}</code></span>
            {/if}
          </td>
          <td>
            <span class="status" class:failure={run.result === 'failure' || run.result === 'timeout'}>
              {label(run.phase)}{run.result ? ` · ${label(run.result)}` : ''}
            </span>
            {#if run.review_required}
              <div><span class="status attention">Review required</span></div>
            {/if}
          </td>
          <td><code>{duration(queued ? run.admitted_ms : run.dispatched_ms, end)}</code></td>
          <td>{#if run.schedule_id}<a href={href('schedule', run.schedule_id)}>{run.schedule_id}</a>{:else}Manual{/if}</td>
          <td>
            {#if event === null}
              <span class="muted">Unknown</span>
            {:else}
              <time datetime={new Date(event).toISOString()}>{utc(event)}</time>
              <span class="table-secondary">{run.completed_ms !== null ? 'Completed' :
                run.dispatched_ms !== null ? 'Dispatched' : run.admitted_ms !== null ? 'Admitted' : 'Due'}</span>
            {/if}
          </td>
          {#if runAction}<td>{@render runAction(run)}</td>{/if}
        </tr>
      {/each}
    </tbody>
  </table>
</div>
