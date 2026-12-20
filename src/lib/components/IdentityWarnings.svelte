<script lang="ts">
  // Warnings about the active identity's reachability, each with the
  // button its sentence names. Rendered once by the layout so it shows on
  // every page; the buttons do the fix here rather than navigating away.
  import { onMount } from "svelte";
  import { goto } from "$app/navigation";
  import { api, errorText } from "$lib/api";
  import {
    activeIdentity,
    identityHealth,
    keyRejected,
    notePublishOutcome,
    refreshPublishedStatus,
    republishError,
  } from "$lib/stores/identity";
  import { identityWarnings, type IdentityWarning } from "$lib/identityHealth";

  // Prekey expiry is absolute, so the warnings move with the clock even
  // between lookups.
  let now = $state(Math.floor(Date.now() / 1000));
  onMount(() => {
    const tick = setInterval(() => (now = Math.floor(Date.now() / 1000)), 60_000);
    return () => clearInterval(tick);
  });

  let warnings = $derived(
    $activeIdentity
      ? identityWarnings({
          health: $identityHealth,
          publishConfigured: $activeIdentity.publish_configured,
          republishError: $republishError,
          keyExpiresAt: $activeIdentity.tsig_expires_at,
          keyRejected: $keyRejected,
          now,
        })
      : [],
  );

  let busy = $state(false);
  let failure = $state("");

  async function act(w: { action: IdentityWarning["action"]; button: string }) {
    if (w.action === "settings") {
      void goto("/settings");
      return;
    }
    // Renewing signs a challenge with the passphrase, which only the
    // Identities page asks for.
    if (w.action === "renew_key") {
      void goto("/identities?renew=1");
      return;
    }
    busy = true;
    failure = "";
    try {
      if (w.action === "publish") {
        await api.publishIdentity();
        republishError.set(null);
      } else if (w.action === "refresh_prekeys") {
        // Same defaults as the Refresh prekeys form: 50 keys, 24 hours.
        await api.refreshPrekeys({ count: 50, ttl_seconds: 86400 });
      }
      notePublishOutcome(null);
      await refreshPublishedStatus();
    } catch (err) {
      notePublishOutcome(err);
      failure = `${w.button} failed: ${errorText(err)}`;
    } finally {
      busy = false;
    }
  }
</script>

{#if warnings.length > 0}
  <div class="identity-warnings" role="status">
    {#each warnings as w (w.text)}
      <div class="identity-warning {w.tone}">
        <span>{w.text}</span>
        <button class:primary={w.tone !== "unknown"} disabled={busy} onclick={() => act(w)}>
          {busy && w.action !== "settings" && w.action !== "renew_key" ? "Working…" : w.button}
        </button>
        {#if w.secondary}
          {@const second = w.secondary}
          <button disabled={busy} onclick={() => act(second)}>{second.button}</button>
        {/if}
      </div>
    {/each}
    {#if failure}<p class="error">{failure}</p>{/if}
  </div>
{/if}

<style>
  .identity-warnings {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    padding: 0.75rem 1.75rem 0;
  }
  .identity-warning {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 1rem;
    padding: 0.6rem 0.8rem;
    border: 1px solid var(--border);
    border-left-width: 4px;
    border-radius: var(--radius-md);
    color: var(--text);
  }
  .identity-warning.alarm {
    border-left-color: var(--danger);
  }
  .identity-warning.warn {
    border-left-color: var(--warn);
  }
  .identity-warning.unknown {
    border-left-color: var(--muted);
  }
  .identity-warning button {
    flex-shrink: 0;
  }
</style>
