<script lang="ts">
  import { onMount, type Snippet } from "svelte";

  let {
    title,
    onclose,
    children,
  }: { title: string; onclose: () => void; children: Snippet } = $props();

  let dialogEl: HTMLDivElement | undefined = $state();

  onMount(() => {
    // Back to whatever opened it, so keyboard users keep their place.
    const opener = document.activeElement;
    const first = dialogEl?.querySelector<HTMLElement>(
      ".body input:not([type=checkbox]), .body button",
    );
    (first ?? dialogEl)?.focus();
    return () => {
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  });

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      onclose();
    }
  }
</script>

<svelte:window {onkeydown} />

<div class="backdrop" onclick={onclose} aria-hidden="true"></div>
<div
  bind:this={dialogEl}
  class="dialog"
  role="dialog"
  aria-modal="true"
  aria-label={title}
  tabindex="-1"
>
  <header>
    <h3>{title}</h3>
    <button type="button" class="close" onclick={onclose} aria-label="Close">×</button>
  </header>
  <div class="body">{@render children()}</div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(15, 18, 30, 0.4);
    z-index: 50;
  }
  .dialog {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    width: min(440px, calc(100vw - 2rem));
    max-height: calc(100vh - 4rem);
    background: var(--surface);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-md);
    display: flex;
    flex-direction: column;
    z-index: 51;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    padding: 1rem 1.1rem;
    border-bottom: 1px solid var(--border-soft);
  }
  h3 {
    margin: 0;
    font-size: 15px;
    overflow-wrap: anywhere;
  }
  .close {
    width: 32px;
    min-height: 32px;
    padding: 0;
    border-radius: 50%;
    font-size: 18px;
    line-height: 1;
    flex-shrink: 0;
  }
  .body {
    padding: 1rem 1.1rem 1.1rem;
    overflow-y: auto;
  }
  .body :global(.small) {
    font-size: 12px;
  }
</style>
