<script lang="ts">
  // Shown when another computer is in use for the active account, or every
  // computer was signed out. This computer writes nothing until the user
  // presses "Use it here", which registers a fresh login key here; from
  // then on new messages reach this computer and the other one stops.
  // Messages already delivered to the other computer stay there.
  import { onMount } from "svelte";
  import { api, errorText } from "$lib/api";
  import {
    activeIdentity,
    inUseHere,
    refreshActiveIdentity,
    refreshHandover,
  } from "$lib/stores/identity";

  // A write refused anywhere in the app turns the host's flag off; this
  // picks that up without waiting for the next unlock. Local call only.
  onMount(() => {
    const tick = setInterval(() => void refreshHandover(), 60_000);
    return () => clearInterval(tick);
  });

  let passphrase = $state("");
  let busy = $state(false);
  let failure = $state("");

  // A passphrase typed for one account must not be sent for another.
  $effect(() => {
    void $activeIdentity?.username;
    passphrase = "";
    failure = "";
  });

  async function useItHere() {
    if (!passphrase) {
      failure = "Enter your passphrase first.";
      return;
    }
    busy = true;
    failure = "";
    const asked = $activeIdentity?.username;
    try {
      await api.takeOverHere(passphrase);
      passphrase = "";
      if ($activeIdentity?.username === asked) inUseHere.set(true);
      // The host rebuilt the client with the new key.
      await refreshActiveIdentity();
    } catch (err) {
      // Cleared either way: it is the identity passphrase.
      passphrase = "";
      failure = `Use it here failed: ${errorText(err)}`;
      void refreshHandover();
    } finally {
      busy = false;
    }
  }
</script>

{#if $activeIdentity && !$inUseHere}
  <div class="handover" role="status">
    <div class="text">
      <strong>Your account is in use on another computer</strong>
      <span
        >Or every computer was signed out. New messages go to the computer in use, not this
        one. Enter your passphrase to use it on this computer.</span
      >
    </div>
    <form
      class="actions"
      onsubmit={(e) => {
        e.preventDefault();
        void useItHere();
      }}
    >
      <input
        type="password"
        placeholder="Passphrase"
        autocomplete="current-password"
        bind:value={passphrase}
        disabled={busy}
      />
      <button type="submit" class="primary" disabled={busy}>
        {busy ? "Working…" : "Use it here"}
      </button>
    </form>
    {#if failure}<p class="error">{failure}</p>{/if}
  </div>
{/if}

<style>
  .handover {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem 1rem;
    margin: 0.75rem 1.75rem 0;
    padding: 0.6rem 0.8rem;
    border: 1px solid var(--border);
    border-left: 4px solid var(--warn);
    border-radius: var(--radius-md);
    color: var(--text);
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
  }
  .actions {
    display: flex;
    gap: 0.5rem;
    flex-shrink: 0;
  }
  .error {
    flex-basis: 100%;
    margin: 0;
  }
</style>
