<script lang="ts">
  // "Sign out every computer": registers a new login key with the node and
  // throws it away, so no computer can write for this account until "Use
  // it here" is pressed on one of them. For a lost or stolen computer.
  import { api, errorText } from "$lib/api";
  import { activeIdentity, inUseHere } from "$lib/stores/identity";

  let open = $state(false);
  let passphrase = $state("");
  let busy = $state(false);
  let failure = $state("");
  let done = $state("");

  async function signOut() {
    if (!passphrase) {
      failure = "Enter your passphrase first.";
      return;
    }
    busy = true;
    failure = "";
    const asked = $activeIdentity?.username;
    try {
      await api.signOutEverywhere(passphrase);
      if ($activeIdentity?.username === asked) inUseHere.set(false);
      open = false;
      done = "Every computer is signed out. Press Use it here on the one you want to use.";
    } catch (err) {
      failure = `Sign out failed: ${errorText(err)}`;
    } finally {
      passphrase = "";
      busy = false;
    }
  }
</script>

<h2>Other computers</h2>
<p class="muted small">
  One computer at a time is in use for this account. If a computer with this account is
  lost or stolen, sign every computer out, then press Use it here on the one you keep.
</p>
{#if done}<p class="pass small">{done}</p>{/if}
{#if !open}
  <button
    type="button"
    onclick={() => {
      open = true;
      done = "";
      failure = "";
    }}
  >
    Sign out every computer
  </button>
{:else}
  <p class="warn small">
    Every computer, this one included, stops sending updates for this account until you
    press Use it here on one of them. Someone who knows your passphrase can still do that.
  </p>
  <label>
    <span>Passphrase</span>
    <input type="password" bind:value={passphrase} disabled={busy} />
  </label>
  <div class="actions">
    <button type="button" class="danger" onclick={signOut} disabled={busy}>
      {busy ? "Signing out…" : "Sign out every computer"}
    </button>
    <button
      type="button"
      onclick={() => {
        open = false;
        passphrase = "";
        failure = "";
      }}
      disabled={busy}
    >
      Cancel
    </button>
  </div>
{/if}
{#if failure}<p class="error small">{failure}</p>{/if}

<style>
  h2 {
    margin: 1.5rem 0 0.5rem;
    font-size: 0.95rem;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .small {
    font-size: 12px;
  }
  .actions {
    display: flex;
    gap: 0.5rem;
    margin-top: 0.5rem;
  }
</style>
