<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError, type Admission, type Input, type TaskDefinition } from './api';
  import TaskForm from './TaskForm.svelte';
  import { href, label, taskHistoryHref, type Actions } from './view';

  let { id, actions, openRun }: { id: string; actions: Actions; openRun: (run: Admission) => void } = $props();
  let task = $state<TaskDefinition>();
  let selected = $state<number>();
  let selectedInput = $derived.by(() => {
    if (!task || selected === undefined) return;
    const argument = task.definition.arguments[selected];
    if (argument && 'input' in argument) return task.inputs.find(input => input.id === argument.input);
  });

  onMount(() => {
    const controller = new AbortController();
    api('task_definition', { task_id: id }, controller.signal).then(definition => {
      task = definition;
    }).catch(error => {
      if (controller.signal.aborted) return;
      if (error instanceof ApiError && error.serviceError && error.message === 'InvalidInputs') {
        actions.showError('This task definition is unavailable.');
      } else {
        actions.showError(error);
      }
    });
    return () => controller.abort();
  });

  function duration(seconds: number) {
    const unit = seconds % 3600 === 0 ? 'hour' : seconds % 60 === 0 ? 'minute' : 'second';
    const count = seconds / { hour: 3600, minute: 60, second: 1 }[unit];
    return new Intl.NumberFormat('en', { style: 'unit', unit, unitDisplay: 'long' }).format(count);
  }

  function inputValue(input: Input, value: string | boolean) {
    return input.type === 'string' ? JSON.stringify(value) : String(value);
  }
</script>

{#snippet defaultValue(input: Input)}
  {#if input.default === null}None{:else}<code>{inputValue(input, input.default)}</code>{/if}
{/snippet}

{#snippet choices(input: Input)}
  {#if input.choices}
    <code>{input.choices.map(value => inputValue(input, value)).join(', ')}</code>
  {:else if input.type === 'boolean'}
    Both values
  {:else}
    No list specified
  {/if}
{/snippet}

<p class="breadcrumb"><a href={href('tasks')}>Tasks</a></p>
{#if task}
  {const definition = $derived(task.definition)}
  <div class="page-heading">
    <div>
      <h1>{task.label}</h1>
      <code>{task.id}</code>
    </div>
    <a href={taskHistoryHref(task.id)}>Run history</a>
  </div>

  <div class="task-run-form">
    <TaskForm {id} definition={task} {actions} {openRun} />
  </div>

  <div class="definition">
    <div class="definition-facts">
      <section class="definition-panel" aria-labelledby="definition-execution">
        <h2 id="definition-execution">Execution</h2>
        <dl>
          <dt>Program</dt><dd><code>{definition.executable}</code></dd>
          {#if definition.repository}
            <dt>Repository source</dt><dd><code>{definition.repository.source}</code></dd>
            <dt>Branch</dt><dd><code>{definition.repository.branch}</code></dd>
            <dt>Working directory</dt>
            <dd>
              {#if definition.repository.directory}<code>{definition.repository.directory}</code>
              {:else}Repository root{/if}
            </dd>
          {:else}
            <dt>Working directory</dt><dd><code>{definition.working_directory}</code></dd>
          {/if}
          {#if definition.python_environment}
            <dt>Shared Python environment</dt>
            <dd><code>{definition.python_environment}</code></dd>
          {/if}
          <dt>{definition.credential?.scope === 'shared' ? 'Shared credential' : 'Task credential'}</dt>
          <dd>{#if definition.credential}<code>{definition.credential.name}</code>{:else}None configured{/if}</dd>
          {#if definition.credential}
            <dt>Delivery</dt>
            <dd>{definition.credential.delivery === 'stdin' ? 'One-time delivery on standard input' : 'Private file'}</dd>
          {/if}
        </dl>
      </section>

      <section class="definition-panel" aria-labelledby="definition-timing">
        <h2 id="definition-timing">Timing</h2>
        <dl>
          <dt>Timeout</dt>
          <dd>
            {duration(definition.timeout.seconds)}
            {#if definition.timeout.matches_default}<small>Default value</small>{/if}
          </dd>
          <dt>Grace period</dt>
          <dd>
            {duration(definition.cleanup_grace.seconds)}
            {#if definition.cleanup_grace.matches_default}<small>Default value</small>{/if}
          </dd>
        </dl>
      </section>
    </div>

    <section class="definition-panel" aria-labelledby="definition-arguments">
      <h2 id="definition-arguments">Arguments</h2>
      {#if definition.arguments.length}
        <ol class="arguments" role="list">
          {#each definition.arguments as argument, index}
            <li>
              {#if 'literal' in argument}
                <span class="argument"><code>{JSON.stringify(argument.literal)}</code><span>Literal</span></span>
              {:else}
                <button class="argument" type="button" aria-expanded={selected === index}
                  aria-controls="definition-argument-input"
                  onclick={() => { selected = selected === index ? undefined : index; }}>
                  <code>{argument.input}</code><span>Input reference</span>
                </button>
              {/if}
            </li>
          {/each}
        </ol>
        <div id="definition-argument-input" aria-live="polite">
          {#if selectedInput}
            <div class="argument-input">
              <h3>Input <code>{selectedInput.id}</code></h3>
              <dl>
                <dt>Type</dt><dd>{label(selectedInput.type)}</dd>
                <dt>Required</dt><dd>{selectedInput.required ? 'Yes' : 'No'}</dd>
                <dt>Default</dt><dd>{@render defaultValue(selectedInput)}</dd>
                <dt>Allowed values</dt><dd>{@render choices(selectedInput)}</dd>
              </dl>
            </div>
          {/if}
        </div>
      {:else}
        <p class="empty">No arguments declared.</p>
      {/if}
    </section>

    <section aria-labelledby="definition-inputs">
      <h2 class="input-heading" id="definition-inputs">Inputs</h2>
      {#if task.inputs.length}
        <div class="table-frame">
          <table aria-labelledby="definition-inputs">
            <thead>
              <tr>
                <th scope="col">Input</th><th scope="col">Type</th><th scope="col">Required</th>
                <th scope="col">Default</th><th scope="col">Allowed values</th>
              </tr>
            </thead>
            <tbody>
              {#each task.inputs as input (input.id)}
                <tr>
                  <th scope="row"><code>{input.id}</code></th>
                  <td>{label(input.type)}</td>
                  <td>{input.required ? 'Yes' : 'No'}</td>
                  <td>{@render defaultValue(input)}</td>
                  <td>{@render choices(input)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else}
        <p class="empty definition-panel">No inputs declared.</p>
      {/if}
    </section>
  </div>
{:else}
  <h1>Task definition</h1>
{/if}

<style>
  .breadcrumb { color: var(--muted); margin: 0 0 .4rem; }
  .page-heading code { overflow-wrap: anywhere; }
  .task-run-form { margin-block-end: 1rem; }
  .definition, .definition-facts { display: grid; gap: 1rem; }
  .definition-facts { grid-template-columns: minmax(0, 1.4fr) minmax(0, 1fr); }
  .definition-panel { border: 1px solid var(--ink); background: var(--surface); }
  .definition h2, h3 { margin: 0; padding: .6rem .85rem; }
  .definition-panel h2 { border-bottom: 1px solid var(--line); }
  .definition .input-heading { padding-inline: 0; }
  dl { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.55fr); margin: 0; }
  dt, dd { padding: .55rem .85rem; margin: 0; overflow-wrap: anywhere; }
  dt, .argument > span { color: var(--muted); }
  dl > :nth-child(n+3) { border-top: 1px solid var(--line); }
  small { display: inline-block; background: var(--subtle); padding: 0 .3rem; }
  .arguments {
    display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 10rem), 1fr));
    gap: 1px; padding: 0; margin: 0; list-style: none; background: var(--line);
  }
  .argument {
    display: grid; width: 100%; height: 100%; align-content: start; text-align: left;
    padding: .55rem .85rem; background: var(--surface); overflow-wrap: anywhere;
  }
  .argument > span { font-size: .875rem; font-weight: 400; }
  button.argument { border: 0; }
  button.argument:focus-visible { outline-offset: -3px; }
  button.argument[aria-expanded="true"] { background: var(--subtle); box-shadow: inset 3px 0 var(--blue); }
  .argument-input { border-top: 1px solid var(--line); }
  .argument-input h3 { background: var(--subtle); font-size: 1rem; }
  .argument-input dl { max-width: 40rem; }
  th, td { padding: .55rem .65rem; overflow-wrap: anywhere; }
  tbody th { background: var(--surface); border-top: 1px solid var(--line); }
  .empty { margin: 0; padding: .65rem .85rem; }
  @media (max-width: 45rem) {
    .definition-facts { grid-template-columns: 1fr; }
    th, td { padding-inline: .3rem; }
  }
  @media (pointer: coarse) {
    button.argument { min-height: 44px; }
  }
</style>
