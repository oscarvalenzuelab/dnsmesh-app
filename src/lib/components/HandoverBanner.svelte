<script lang="ts">
  // Shown when another computer is in use for the active account, or every
  // computer was signed out, or this computer's login key is about to run
  // out or has. This computer writes nothing while another one is in use.
  // Both buttons register a fresh login key here ("Use it here" and "Renew
  // key" are the same call); from then on new messages reach this computer
  // and any other one stops. Messages already delivered elsewhere stay there.
  import { onMount } from "svelte";
  import { api, errorText } from "$lib/api";
  import { accountBanner } from "$lib/accountBanner";
  import {
    activeIdentity,
    inUseHere,
    keyExpiresAt,
    refreshActiveIdentity,
    refreshHandover,
  } from "$lib/stores/identity";

  // A write refused anywhere in the app turns the host's flag off; this
  // picks that up without waiting for the next unlock. Local call only.
  // The clock moves the key warning between checks.
  let now = $state(Math.floor(Date.now() / 1000));
  onMount(() => {
    const tick = setInterval(() => {
      now = Math.floor(Date.now() / 1000);
      void refreshHandover();
    }, 60_000);
    return () => clearInterval(tick);
  });

  let banner = $derived(
    $activeIdentity
      ? accountBanner({ inUseHere: $inUseHere, keyExpiresAt: $keyExpiresAt, now })
      : null,
  );

  let passphrase = $state("");
  let busy = $state(false);
  let failure = $state("");

  // A passphrase typed for one account must not be sent for another.
  $effect(() => {
    void $activeIdentity?.username;
    passphrase = "";
    failure = "";
  });

  async function useItHere(button: string) {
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
      failure = `${button} failed: ${errorText(err)}`;
      void refreshHandover();
    } finally {
      busy = false;
    }
  }
</script>

{#if banner}
  {@const b = banner}
  <div class="handover {b.tone}" role="status">
    <div class="text">
      <strong>{b.title}</strong>
      <span>{b.text}</span>
    </div>
    <form
      class="actions"
      onsubmit={(e) => {
        e.preventDefault();
        void useItHere(b.button);
      }}
    >
      <input
        type="password"
        placeholder="Passphrase"
        autocomplete="current-password"
        bind:value={passphrase}
        disabled={busy}
      />
      <button type="submit" class="primary" disabled={busy} aria-busy={busy}>
        {b.button}
      </button>
      {#if busy}<span class="working">Working…</span>{/if}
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
  .handover.alarm {
    border-left-color: var(--danger);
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
