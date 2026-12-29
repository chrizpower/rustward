<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Actions } from './view';

  let { action, actions, children, disabled = false, primary = false, destructive = false, describedBy, name }: {
    action: () => Promise<unknown>;
    actions: Actions;
    children: Snippet;
    disabled?: boolean;
    primary?: boolean;
    destructive?: boolean;
    describedBy?: string;
    name?: string;
  } = $props();
  let busy = $state(false);

  async function click() {
    if (busy) return;
    actions.clearError();
    busy = true;
    try {
      await action();
    } catch (error) {
      actions.showError(error);
    } finally {
      busy = false;
    }
  }
</script>

<button type="button" class={{ primary, destructive }} disabled={disabled} aria-disabled={busy || undefined}
  aria-describedby={describedBy} aria-label={name} onclick={click}>
  {@render children()}
</button>
