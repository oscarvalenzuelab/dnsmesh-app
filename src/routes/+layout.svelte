<script lang="ts">
  import { onMount } from "svelte";
  import { get } from "svelte/store";
  import { page } from "$app/state";
  import { goto } from "$app/navigation";
  import {
    activeIdentity,
    clearIdentityHealth,
    inUseHere,
    noteRepublish,
    refreshActiveIdentity,
    refreshPublishedStatus,
  } from "$lib/stores/identity";
  import IdentityWarnings from "$lib/components/IdentityWarnings.svelte";
  import HandoverBanner from "$lib/components/HandoverBanner.svelte";
  import { clearInbox, hydrateInbox, pollInbox } from "$lib/stores/inbox";
  import { contacts, refreshContacts } from "$lib/stores/contacts";
  import { clearSent, hydrateSent } from "$lib/stores/sent";
  import {
    clearGroups,
    refreshGroups,
    requestCount,
    syncGroups,
  } from "$lib/stores/groups";
  import { clearIntros } from "$lib/stores/intros";
  import { watchRequests, type RequestNotice } from "$lib/stores/requestNotices";
  import {
    isPermissionGranted,
    requestPermission,
    sendNotification,
  } from "@tauri-apps/plugin-notification";
  import { clearWall } from "$lib/stores/wall";
  import {
    api,
    isCommandError,
    type IdentitySummary,
  } from "$lib/api";

  let { children } = $props();

  let identities = $state<IdentitySummary[]>([]);
  let switchTarget = $state<string>("");
  let switchPassphrase = $state<string>("");
  let switchBusy = $state<boolean>(false);
  let switchError = $state<string>("");
  let identityMenuOpen = $state<boolean>(false);
  let overflowOpen = $state<boolean>(false);

  let firstRun = $derived(identities.length === 0 && !$activeIdentity);

  // Background poll handle. Started after unlock, cleared on lock.
  let pollHandle: ReturnType<typeof setInterval> | null = null;
  const POLL_INTERVAL_MS = 60_000;

  // Check for mail, then answer what groups want answered. Each check
  // also brings in new requests.
  async function checkMail() {
    await pollInbox();
    if (get(activeIdentity)) await syncGroups();
  }

  // A system notification for a request that arrives while the app is not
  // in front. It never carries the message.
  async function showNotice(notice: RequestNotice) {
    const owner = get(activeIdentity)?.username;
    try {
      let granted = await isPermissionGranted();
      if (!granted) granted = (await requestPermission()) === "granted";
      // Not for an identity that was locked while permission was asked.
      if (granted && get(activeIdentity)?.username === owner) sendNotification(notice);
    } catch (err) {
      console.warn("notification failed", err);
    }
  }

  onMount(() =>
    watchRequests({
      inFront: () => document.visibilityState === "visible" && document.hasFocus(),
      notify: (notice) => void showNotice(notice),
    }),
  );

  function startPolling() {
    if (pollHandle !== null) return;
    pollHandle = setInterval(() => {
      void checkMail();
    }, POLL_INTERVAL_MS);
  }

  function stopPolling() {
    if (pollHandle !== null) {
      clearInterval(pollHandle);
      pollHandle = null;
    }
  }

  // Identity re-publish heartbeat. Fires once immediately after unlock,
  // then every 24h. publish_identity() in the SDK is idempotent (writes
  // a fresh signature over the same TXT name) so unconditional refresh
  // is safe and keeps alpha testers discoverable across long gaps
  // between sessions.
  //
  // Driven by an $effect on $activeIdentity rather than imperative
  // start/stop calls: the identities page unlock/create flow updates
  // the store via refreshActiveIdentity() but doesn't run topbar code,
  // so a lifecycle-hook-driven heartbeat would miss the primary unlock
  // path.
  let republishHandle: ReturnType<typeof setInterval> | null = null;
  const REPUBLISH_INTERVAL_MS = 24 * 60 * 60 * 1000;

  async function runRepublish() {
    try {
      const who = get(activeIdentity)?.username;
      const res = await api.maybeRepublishIdentity();
      noteRepublish(res, who);
      if (res.action === "republished") {
        // The Identities page reads $publishedStatus to decide between
        // the Publish button and the "live in DNS" badge. After an
        // auto-refresh from a previously-not_published state the badge
        // would otherwise stay stale until the next manual lookup.
        void refreshPublishedStatus();
      } else if (res.action === "failed") {
        console.warn("[republish] failed:", res.reason);
      }
    } catch (err) {
      console.warn("[republish] threw:", err);
    }
  }

  function startRepublishHeartbeat() {
    if (republishHandle !== null) return;
    void runRepublish();
    republishHandle = setInterval(
      () => void runRepublish(),
      REPUBLISH_INTERVAL_MS,
    );
  }

  // Prekey upkeep. The backend checks DNS and only writes when the
  // prekeys are few or within two days of running out, and only on the
  // computer in use, so an hourly check is cheap. Without it a new
  // identity had no prekeys until somebody pressed a button, and senders
  // would be asked to give up forward secrecy.
  let prekeyHandle: ReturnType<typeof setInterval> | null = null;
  const PREKEY_CHECK_INTERVAL_MS = 60 * 60 * 1000;

  async function runPrekeyCheck() {
    try {
      const who = get(activeIdentity)?.username;
      const res = await api.maybeRefreshPrekeys();
      if (get(activeIdentity)?.username !== who) return;
      if (res.action === "refreshed") {
        // Clears the "prekeys run out" warning.
        void refreshPublishedStatus();
      } else if (res.action === "not_in_use") {
        inUseHere.set(false);
      } else if (res.action === "failed") {
        console.warn("[prekeys] refresh failed:", res.reason);
      }
    } catch (err) {
      console.warn("[prekeys] threw:", err);
    }
  }

  function startPrekeyUpkeep() {
    if (prekeyHandle !== null) return;
    void runPrekeyCheck();
    prekeyHandle = setInterval(() => void runPrekeyCheck(), PREKEY_CHECK_INTERVAL_MS);
  }

  function stopPrekeyUpkeep() {
    if (prekeyHandle !== null) {
      clearInterval(prekeyHandle);
      prekeyHandle = null;
    }
  }

  function stopRepublishHeartbeat() {
    if (republishHandle !== null) {
      clearInterval(republishHandle);
      republishHandle = null;
    }
  }

  // Drives every per-identity side effect from the $activeIdentity store:
  // hydrate per-identity disk-backed stores, fire one fresh poll, schedule
  // the periodic inbox poll, run the 24h re-publish heartbeat, and clean
  // up on lock / switch / component destroy.
  //
  // Lifecycle-hook-driven setup misses the Identities-page unlock path,
  // which flips $activeIdentity via refreshActiveIdentity() but never
  // reaches topbar code. The republish heartbeat hit the same trap
  // historically and was switched to this pattern; the inbox polling
  // and store hydration are now folded into the same effect so all
  // per-identity work has one source of truth.
  $effect(() => {
    const ident = $activeIdentity;
    if (!ident) return;
    void hydrateSent(ident.username);
    void hydrateInbox();
    void refreshContacts();
    void refreshGroups().catch((err) =>
      console.warn("group initial refresh failed", err),
    );
    void checkMail();
    startPolling();
    startRepublishHeartbeat();
    startPrekeyUpkeep();
    return () => {
      stopPolling();
      clearInbox();
      clearSent();
      clearIntros();
      clearGroups();
      clearWall();
      contacts.set([]);
      stopRepublishHeartbeat();
      stopPrekeyUpkeep();
    };
  });

  onMount(async () => {
    await refreshActiveIdentity();
    await reloadList();
    if (
      !get(activeIdentity) &&
      identities.length === 0 &&
      page.url.pathname !== "/identities"
    ) {
      void goto("/identities?onboarding=1", { replaceState: true });
    }
  });

  async function reloadList() {
    try {
      identities = await api.listIdentities();
    } catch {
      identities = [];
    }
  }

  function toggleIdentityMenu() {
    identityMenuOpen = !identityMenuOpen;
    overflowOpen = false;
    switchError = "";
    if (identityMenuOpen) {
      void reloadList();
    } else {
      switchTarget = "";
      switchPassphrase = "";
      switchNeedsPinConfirm = false;
    }
  }

  function toggleOverflow() {
    overflowOpen = !overflowOpen;
    identityMenuOpen = false;
  }

  function closeMenus() {
    overflowOpen = false;
    identityMenuOpen = false;
  }

  function pickTarget(username: string) {
    switchTarget = username;
    switchPassphrase = "";
    switchError = "";
    switchNeedsPinConfirm = false;
  }

  // Mirrors the Identities page: set when the backend reports
  // `verifier_unpinned` for an identity that predates passphrase
  // verification. Without a confirm affordance here this menu would be a
  // dead end for those identities — the backend requires the opt-in.
  let switchNeedsPinConfirm = $state<boolean>(false);

  async function submitSwitch(confirmPinVerifier = false) {
    if (!switchTarget) {
      switchError = "Pick an identity.";
      return;
    }
    if (!switchPassphrase) {
      switchError = "Passphrase required.";
      return;
    }
    switchBusy = true;
    switchError = "";
    try {
      await api.switchIdentity(
        switchTarget,
        switchPassphrase,
        confirmPinVerifier,
      );
      switchPassphrase = "";
      switchTarget = "";
      switchNeedsPinConfirm = false;
      identityMenuOpen = false;
      await refreshActiveIdentity();
      await reloadList();
    } catch (err) {
      if (isCommandError(err) && err.kind === "legacy_plaintext_db") {
        switchError =
          `${switchTarget} predates local encryption and can't be opened by this ` +
          `version. Re-create the identity from the Identities page.`;
        switchPassphrase = "";
        switchNeedsPinConfirm = false;
      } else if (isCommandError(err) && err.kind === "wrong_passphrase") {
        switchError = "Wrong passphrase.";
        switchPassphrase = "";
        switchNeedsPinConfirm = false;
      } else if (isCommandError(err) && err.kind === "verifier_unpinned") {
        switchError = "";
        switchNeedsPinConfirm = true;
      } else {
        switchError = isCommandError(err) ? err.message : String(err);
        switchNeedsPinConfirm = false;
      }
    } finally {
      switchBusy = false;
    }
  }

  async function lock() {
    activeIdentity.set(null);
    clearIdentityHealth();
    closeMenus();
    switchTarget = "";
    switchPassphrase = "";
    switchNeedsPinConfirm = false;

    void goto("/", { replaceState: false });

    switchBusy = true;
    try {
      await api.lockIdentity();
      await reloadList();
    } catch (err) {
      switchError = isCommandError(err) ? err.message : String(err);
    } finally {
      switchBusy = false;
    }
  }

  function navTo(path: string) {
    closeMenus();
    void goto(path);
  }

  // Click-outside handler for menus.
  function handleDocClick(e: MouseEvent) {
    if (!(overflowOpen || identityMenuOpen)) return;
    const target = e.target as HTMLElement | null;
    if (!target) return;
    if (!target.closest(".topbar")) closeMenus();
  }
</script>

<svelte:document onclick={handleDocClick} />

<div class="app">
  <header class="topbar">
    <a class="brand" href="/" onclick={closeMenus} title="Back to chats">DNSMesh</a>
    <div class="header-actions">
      {#if !firstRun}
        <div class="identity-wrap">
          <button
            type="button"
            class="identity-button"
            onclick={toggleIdentityMenu}
            aria-haspopup="true"
            aria-expanded={identityMenuOpen}
          >
            {#if $activeIdentity}
              <span class="user">{$activeIdentity.name}</span>
              <span class="at">@</span>
              <span class="domain">{$activeIdentity.domain}</span>
            {:else}
              <span class="locked">Locked</span>
            {/if}
            <span class="chev" aria-hidden="true">{identityMenuOpen ? "▲" : "▼"}</span>
          </button>
          {#if identityMenuOpen}
            <div class="menu identity-menu" role="menu">
              {#if identities.length === 0}
                <p class="muted small menu-empty">
                  No identities yet. Open Identities from the menu.
                </p>
              {:else}
                <ul class="menu-list">
                  {#each identities as ident (ident.username)}
                    <li>
                      <button
                        type="button"
                        class="menu-item"
                        class:active={ident.is_active}
                        class:selected={switchTarget === ident.username}
                        onclick={() => pickTarget(ident.username)}
                        disabled={ident.is_active}
                      >
                        <span class="menu-name">
                          {ident.name}@{ident.domain}
                          {#if ident.username !== ident.name && ident.username !== `${ident.name}@${ident.domain}`}
                            <span class="muted">(saved as {ident.username})</span>
                          {/if}
                        </span>
                        {#if ident.is_active}
                          <span class="menu-tag pass">ACTIVE</span>
                        {/if}
                      </button>
                    </li>
                  {/each}
                </ul>
                {#if switchTarget && switchTarget !== $activeIdentity?.username}
                  <form
                    class="menu-form"
                    onsubmit={(e) => {
                      e.preventDefault();
                      submitSwitch();
                    }}
                  >
                    <label>
                      <span>Passphrase for {switchTarget}</span>
                      <input
                        type="password"
                        bind:value={switchPassphrase}
                        autocomplete="current-password"
                      />
                    </label>
                    {#if switchError}
                      <p class="error small">{switchError}</p>
                    {/if}
                    {#if switchNeedsPinConfirm}
                      <p class="warn small">
                        {switchTarget} predates passphrase verification, so
                        there's nothing to check this passphrase against yet.
                        Confirm it's correct and it will be recorded as this
                        identity's verifier. If you're not sure, cancel —
                        recording the wrong one would pin the wrong keys.
                      </p>
                    {/if}
                    <div class="menu-actions">
                      {#if switchNeedsPinConfirm}
                        <button
                          class="primary"
                          type="button"
                          disabled={switchBusy}
                          onclick={() => submitSwitch(true)}
                        >
                          {switchBusy ? "Opening…" : "Confirm and open"}
                        </button>
                      {:else}
                        <button
                          class="primary"
                          type="submit"
                          disabled={switchBusy}
                        >
                          {switchBusy ? "Opening…" : "Open"}
                        </button>
                      {/if}
                      <button
                        type="button"
                        onclick={() => {
                          switchTarget = "";
                          switchPassphrase = "";
                          switchError = "";
                          switchNeedsPinConfirm = false;
                        }}
                        disabled={switchBusy}
                      >
                        Cancel
                      </button>
                    </div>
                  </form>
                {/if}
                {#if $activeIdentity}
                  <div class="menu-actions menu-footer">
                    <button
                      type="button"
                      class="danger"
                      onclick={lock}
                      disabled={switchBusy}
                    >
                      Lock active
                    </button>
                  </div>
                {/if}
              {/if}
            </div>
          {/if}
        </div>
      {/if}
      {#if $requestCount > 0}
        <button
          type="button"
          class="requests-pill"
          onclick={() => navTo("/intro")}
        >
          {$requestCount === 1 ? "1 request waiting" : `${$requestCount} requests waiting`}
        </button>
      {/if}
      <div class="overflow-wrap">
        <button
          type="button"
          class="icon-button"
          onclick={toggleOverflow}
          aria-haspopup="true"
          aria-expanded={overflowOpen}
          aria-label={$requestCount > 0 ? `Open menu (${$requestCount} pending requests)` : "Open menu"}
          title="Menu"
        >
          ☰
          {#if $requestCount > 0}
            <span class="hamburger-dot" aria-hidden="true"></span>
          {/if}
        </button>
        {#if overflowOpen}
          <div class="menu overflow-menu" role="menu">
            <button type="button" class="overflow-item" onclick={() => navTo("/")}>Chat</button>
            <button type="button" class="overflow-item intros-item" onclick={() => navTo("/intro")}>
              <span>Requests</span>
              {#if $requestCount > 0}
                <span class="intro-badge" aria-label={`${$requestCount} pending`}>{$requestCount}</span>
              {/if}
            </button>
            <button type="button" class="overflow-item" onclick={() => navTo("/contacts")}>Contacts</button>
            <button type="button" class="overflow-item" onclick={() => navTo("/identities")}>Identities</button>
            <button type="button" class="overflow-item" onclick={() => navTo("/settings")}>Settings</button>
            <button type="button" class="overflow-item" onclick={() => navTo("/about")}>About</button>
          </div>
        {/if}
      </div>
    </div>
  </header>

  <!-- Its own grid row, always present so `main` keeps the 1fr row; empty
       when there is nothing to warn about. -->
  <div class="identity-strip">
    <HandoverBanner />
    <IdentityWarnings />
  </div>

  <main class="content" class:full={page.url.pathname !== "/"}>
    {@render children()}
  </main>
</div>

<style>
  :global(:root) {
    font-family:
      -apple-system,
      BlinkMacSystemFont,
      "Segoe UI",
      Roboto,
      Inter,
      Helvetica,
      Arial,
      sans-serif;
    font-size: 14px;
    color: var(--text);
    background: var(--bg);
    --text: #1a1a1f;
    --text-strong: #15161c;
    --border: #e2e3e8;
    --border-soft: #ecedf1;
    --border-accent: #d6e0f9;
    --muted: #6b6b73;
    --muted-strong: #4a4a52;
    --accent: #2c5fe1;
    --accent-strong: #1f4bc6;
    --accent-soft: #eaf0ff;
    --accent-softer: #f4f7ff;
    --danger: #c62828;
    --danger-soft: #fdecea;
    --danger-border: #f7c8c4;
    --warn: #c08800;
    --pass: #2e7d32;
    --pass-soft: #e6f4ea;
    --pass-border: #cdebd6;
    --bg: #f4f5f8;
    --surface: #ffffff;
    --surface-alt: #fafbfc;
    --bubble-mine: #2c5fe1;
    --bubble-mine-text: #ffffff;
    --bubble-theirs: #ffffff;
    --bubble-theirs-text: #1a1a1f;
    --code-bg: rgba(15, 18, 30, 0.05);
    --row-hover: rgba(15, 18, 30, 0.03);
    --shadow-sm: 0 1px 2px rgba(15, 18, 30, 0.04);
    --shadow-md: 0 4px 16px rgba(15, 18, 30, 0.08);
    --radius-sm: 6px;
    --radius-md: 10px;
    --radius-lg: 14px;
  }
  @media (prefers-color-scheme: dark) {
    :global(:root) {
      --text: #e6e8ed;
      --text-strong: #f4f6fa;
      --border: #353c4a;
      --border-soft: #2c3340;
      --border-accent: #3a4870;
      --muted: #8a93a3;
      --muted-strong: #b0b8c6;
      --accent: #6691ff;
      --accent-strong: #82a4ff;
      --accent-soft: #2a3450;
      --accent-softer: #232b3f;
      --danger: #ef6b6b;
      --danger-soft: #3a2326;
      --danger-border: #5a2e30;
      --warn: #e6b566;
      --pass: #6cd28f;
      --pass-soft: #1f3327;
      --pass-border: #2f5a3c;
      --bg: #1a1d24;
      --surface: #232730;
      --surface-alt: #2a2f3a;
      --bubble-mine: #4f7bff;
      --bubble-mine-text: #ffffff;
      --bubble-theirs: #2a2f3a;
      --bubble-theirs-text: #e6e8ed;
      --code-bg: rgba(255, 255, 255, 0.07);
      --row-hover: rgba(255, 255, 255, 0.04);
      --shadow-sm: 0 1px 2px rgba(0, 0, 0, 0.3);
      --shadow-md: 0 6px 18px rgba(0, 0, 0, 0.45);
    }
  }
  :global(body) {
    margin: 0;
    padding: 0;
  }
  :global(*) {
    box-sizing: border-box;
  }
  :global(button) {
    font: inherit;
    padding: 0.45em 0.95em;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--surface);
    color: var(--text);
    cursor: pointer;
    min-height: 36px;
    transition: border-color 0.12s ease, background 0.12s ease,
      box-shadow 0.12s ease, color 0.12s ease;
  }
  :global(button:hover:not(:disabled)) {
    border-color: var(--accent);
    color: var(--accent);
  }
  :global(button:focus-visible) {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  :global(button:disabled) {
    cursor: not-allowed;
    opacity: 0.55;
  }
  :global(button.primary) {
    background: var(--accent);
    color: #fff;
    border-color: var(--accent);
    box-shadow: var(--shadow-sm);
  }
  :global(button.primary:hover:not(:disabled)) {
    background: var(--accent-strong);
    border-color: var(--accent-strong);
    color: #fff;
  }
  :global(button.danger) {
    background: #d93636;
    color: #fff;
    border-color: #b71d1d;
  }
  :global(button.danger:hover:not(:disabled)) {
    background: #b71d1d;
    color: #fff;
  }
  :global(input[type="text"], input[type="password"], input[type="number"], input[type="email"], textarea, select) {
    font: inherit;
    padding: 0.5em 0.7em;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--surface);
    color: var(--text);
    width: 100%;
    transition: border-color 0.12s ease, box-shadow 0.12s ease;
  }
  :global(input::placeholder, textarea::placeholder) {
    color: var(--muted);
    opacity: 0.7;
  }
  :global(input[type="text"]:focus, input[type="password"]:focus, input[type="number"]:focus, input[type="email"]:focus, textarea:focus, select:focus) {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }
  :global(table) {
    width: 100%;
    border-collapse: collapse;
  }
  :global(th, td) {
    text-align: left;
    padding: 0.55em 0.75em;
    border-bottom: 1px solid var(--border-soft);
    font-size: 13px;
  }
  :global(th) {
    color: var(--muted);
    font-weight: 600;
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  :global(code) {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
    background: var(--code-bg);
    padding: 0.12em 0.35em;
    border-radius: 4px;
    word-break: break-all;
  }
  :global(a) {
    color: var(--accent);
    text-decoration: none;
  }
  :global(a:hover) {
    text-decoration: underline;
  }
  :global(.error) {
    color: var(--danger);
  }
  :global(.warn) {
    color: var(--warn);
  }
  :global(.pass) {
    color: var(--pass);
  }
  :global(.muted) {
    color: var(--muted);
  }
  :global(label) {
    display: block;
    margin-bottom: 0.85em;
  }
  :global(label > span) {
    display: block;
    font-size: 12px;
    color: var(--muted);
    margin-bottom: 0.3em;
    font-weight: 500;
  }
  :global(h1) {
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  :global(h2, h3) {
    letter-spacing: -0.005em;
  }

  .app {
    display: grid;
    /* The topbar is `auto` so it can grow by the status-bar inset on
       devices with edge-to-edge windows (Android, iOS notch). On
       desktop, env(safe-area-inset-top) resolves to 0 and the row
       collapses to its content height, which matches the prior 52px. */
    grid-template-rows: auto auto 1fr;
    height: 100vh;
    background: var(--bg);
  }
  .topbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    /* Reserve space for the system status bar on top, plus side
       insets for cutouts / rounded corners on phones. Desktop
       falls back to 0. */
    padding:
      max(env(safe-area-inset-top), 0px)
      max(1rem, env(safe-area-inset-right))
      0
      max(1rem, env(safe-area-inset-left));
    /* The grid row is now content-sized, so reserve a min-height
       so the bar doesn't squash when no inset is reported. */
    min-height: 52px;
    box-sizing: content-box;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    position: relative;
    z-index: 5;
  }
  .brand {
    font-weight: 700;
    font-size: 15px;
    letter-spacing: -0.01em;
    color: var(--text-strong);
    text-decoration: none;
  }
  .brand:hover {
    text-decoration: none;
    color: var(--accent);
  }
  .brand::first-letter {
    color: var(--accent);
  }
  .header-actions {
    display: flex;
    align-items: center;
    gap: 0.5rem;
  }
  .identity-wrap, .overflow-wrap {
    position: relative;
  }
  .identity-button {
    background: var(--surface-alt);
    border: 1px solid var(--border);
    border-radius: 999px;
    padding: 0.4em 0.95em;
    display: inline-flex;
    align-items: center;
    gap: 0.35em;
    font-size: 12.5px;
    min-height: 36px;
  }
  .identity-button .user {
    font-weight: 600;
  }
  .identity-button .at,
  .identity-button .domain {
    color: var(--muted);
  }
  .identity-button .locked {
    color: var(--danger);
  }
  .identity-button .chev {
    color: var(--muted);
    font-size: 10px;
    margin-left: 0.2em;
  }
  .icon-button {
    width: 40px;
    min-height: 40px;
    padding: 0;
    border-radius: 50%;
    font-size: 20px;
    line-height: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    position: relative;
  }
  .requests-pill {
    flex-shrink: 0;
    white-space: nowrap;
    padding: 0.3rem 0.7rem;
    border-radius: 999px;
    border: none;
    background: var(--accent);
    color: #fff;
    font-weight: 600;
    font-size: 0.85rem;
    cursor: pointer;
  }
  .hamburger-dot {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
    box-shadow: 0 0 0 2px var(--surface);
  }
  .intros-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5em;
  }
  .intro-badge {
    background: var(--accent);
    color: #fff;
    font-size: 11px;
    font-weight: 700;
    min-width: 20px;
    height: 20px;
    padding: 0 6px;
    border-radius: 10px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    line-height: 1;
  }
  .menu {
    position: absolute;
    top: calc(100% + 6px);
    right: 0;
    z-index: 10;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    box-shadow: var(--shadow-md);
    padding: 0.4rem;
  }
  .identity-menu {
    width: 320px;
    padding: 0.5rem;
  }
  .overflow-menu {
    min-width: 180px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .overflow-item {
    text-align: left;
    background: transparent;
    border: 1px solid transparent;
    padding: 0.6em 0.8em;
    border-radius: 6px;
    min-height: 44px;
  }
  .overflow-item:hover:not(:disabled) {
    background: var(--accent-softer);
    border-color: var(--accent);
  }
  .menu-empty {
    margin: 0;
    padding: 0.4rem 0.6rem;
  }
  .menu-list {
    list-style: none;
    padding: 0;
    margin: 0;
  }
  .menu-list li {
    margin: 0;
  }
  .menu-item {
    width: 100%;
    text-align: left;
    background: transparent;
    border: 1px solid transparent;
    border-radius: 6px;
    padding: 0.4em 0.6em;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 0.5em;
  }
  .menu-item:hover:not(:disabled) {
    background: var(--accent-softer);
    border-color: var(--accent);
  }
  .menu-item.selected {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
  .menu-item.active {
    background: var(--surface-alt);
  }
  .menu-name {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .menu-tag {
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.04em;
  }
  .menu-form {
    margin-top: 0.5rem;
    padding-top: 0.5rem;
    border-top: 1px solid var(--border);
  }
  .menu-actions {
    display: flex;
    gap: 0.4rem;
  }
  .menu-footer {
    margin-top: 0.5rem;
    padding-top: 0.5rem;
    border-top: 1px solid var(--border);
  }
  .small {
    font-size: 12px;
  }
  .content {
    overflow: hidden;
    min-height: 0;
  }
  /* Sub-routes (Settings, Identities, etc.) keep the legacy padded
     layout. The chat shell at `/` paints edge-to-edge. */
  .content.full {
    overflow: auto;
    padding: 1.5rem 1.75rem 2.25rem;
  }
  @media (max-width: 700px) {
    .content.full {
      padding: 1rem 1rem 1.5rem;
    }
  }
</style>
