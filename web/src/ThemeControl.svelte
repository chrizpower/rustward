<script lang="ts">
  import { onMount } from 'svelte';

  type Theme = 'system' | 'light' | 'dark';
  const key = 'rustward-theme';
  const preference = matchMedia('(prefers-color-scheme: dark)');
  let theme = $state<Theme>('system');

  function apply() {
    document.documentElement.dataset.theme =
      theme === 'system' ? (preference.matches ? 'dark' : 'light') : theme;
  }

  onMount(() => {
    const saved = localStorage.getItem(key);
    if (saved === 'light' || saved === 'dark') theme = saved;
    apply();
    preference.addEventListener('change', apply);
    return () => preference.removeEventListener('change', apply);
  });
</script>

<fieldset class="theme-control" data-choice={theme} onchange={() => {
  localStorage.setItem(key, theme);
  apply();
}}>
  <legend class="visually-hidden">Theme</legend>
  <label>
    <input type="radio" name="theme" value="light" bind:group={theme} aria-label="Light" title="Light" />
    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2v3m0 14v3M2 12h3m14 0h3M5 5l2 2m10 10 2 2M19 5l-2 2M7 17l-2 2" />
    </svg>
  </label>
  <label>
    <input type="radio" name="theme" value="system" bind:group={theme} aria-label="System" title="System" />
    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <rect x="3" y="4" width="18" height="12" rx="1" />
      <path d="M12 16v4m-4 0h8" />
    </svg>
  </label>
  <label>
    <input type="radio" name="theme" value="dark" bind:group={theme} aria-label="Dark" title="Dark" />
    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <path d="M20.5 15.1A8.5 8.5 0 0 1 8.9 3.5a8.7 8.7 0 1 0 11.6 11.6Z" />
    </svg>
  </label>
</fieldset>

<style>
  .theme-control {
    position: relative;
    display: flex;
    align-items: center;
    flex: none;
    min-inline-size: 0;
    margin: 0;
    margin-inline-start: auto;
    padding: 2px;
    border: 1px solid var(--control-edge);
    background: var(--subtle);
  }
  @media (max-width: 47.5rem) {
    .theme-control { position: absolute; right: 1rem; top: .85rem; }
  }
  .theme-control::before {
    content: '';
    position: absolute;
    inset: 2px auto 2px 2px;
    width: var(--theme-option-size);
    box-sizing: border-box;
    border: 1px solid var(--control-edge);
    background: var(--surface);
    transform: translateX(100%);
    pointer-events: none;
  }
  [data-choice="light"]::before { transform: translateX(0); }
  [data-choice="dark"]::before { transform: translateX(200%); }
  @media (prefers-reduced-motion: no-preference) {
    .theme-control::before { transition: transform 150ms ease-out; }
  }
  label {
    position: relative;
    display: grid;
    place-items: center;
    width: var(--theme-option-size);
    height: var(--theme-option-size);
  }
  input { position: absolute; inset: 0; width: 100%; height: 100%; opacity: 0; margin: 0; cursor: pointer; }
  label:has(input:focus-visible) { outline: 2px solid var(--focus); outline-offset: -3px; }
  svg { width: 1.125rem; height: 1.125rem; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
</style>
