<script lang="ts">
  import { errorText, type GroupChange, type GroupView } from "$lib/api";
  import ContactChecklist from "$lib/components/ContactChecklist.svelte";
  import Modal from "$lib/components/Modal.svelte";
  import {
    MAX_GROUP_PEOPLE,
    changeGroup,
    groupFailures,
    memberNotes,
  } from "$lib/stores/groups";

  let { group, onclose }: { group: GroupView; onclose: () => void } = $props();

  let busy = $state(false);
  let error = $state("");
  let adding = $state(false);
  let selected = $state<string[]>([]);
  let renaming = $state(false);
  let name = $state("");
  // What the user has to confirm: an address to remove, or the end of the
  // group.
  let confirming = $state<string | null>(null);
  const THE_END = "end";

  const open = $derived(group.state === "joined");
  const canEdit = $derived(open && group.owned);
  const inGroup = $derived(group.members.filter((m) => !m.has_left));
  const unreachable = $derived(
    new Set(
      $groupFailures
        .filter((f) => f.group_id_hex === group.group_id_hex)
        .map((f) => f.address),
    ),
  );
  const now = $derived.by(() => {
    void group;
    return Math.floor(Date.now() / 1000);
  });

  async function change(what: GroupChange): Promise<boolean> {
    error = "";
    busy = true;
    try {
      const done = await changeGroup(group.group_id_hex, what);
      confirming = null;
      return done;
    } catch (err) {
      error = errorText(err);
      return false;
    } finally {
      busy = false;
    }
  }

  async function add() {
    if (await change({ kind: "add", addresses: selected })) {
      selected = [];
      adding = false;
    }
  }

  async function rename() {
    if (await change({ kind: "rename", name: name.trim() })) renaming = false;
  }

  async function end() {
    if (await change({ kind: group.owned ? "close" : "leave" })) onclose();
  }
</script>

<Modal title={group.name} {onclose}>
  {#if group.state === "closed"}
    <p class="muted small">This group is closed. You can still read it.</p>
  {:else if group.state === "left"}
    <p class="muted small">You left this group. You can still read it.</p>
  {/if}

  {#if canEdit}
    {#if renaming}
      <form class="row" onsubmit={(e) => { e.preventDefault(); void rename(); }}>
        <input
          type="text"
          bind:value={name}
          maxlength="64"
          aria-label="New name"
          disabled={busy}
        />
        <button type="submit" class="primary" disabled={busy || !name.trim()}>Save</button>
        <button type="button" onclick={() => (renaming = false)} disabled={busy}>Cancel</button>
      </form>
    {:else}
      <div class="row">
        <button
          type="button"
          onclick={() => { name = group.name; renaming = true; }}
          disabled={busy}>Rename</button>
        {#if !adding}
          <button
            type="button"
            onclick={() => (adding = true)}
            disabled={busy || inGroup.length >= MAX_GROUP_PEOPLE}
          >Add people</button>
        {/if}
      </div>
    {/if}
    {#if adding}
      <form class="add" onsubmit={(e) => { e.preventDefault(); void add(); }}>
        <ContactChecklist
          bind:selected
          exclude={inGroup.map((m) => m.address)}
          max={MAX_GROUP_PEOPLE - inGroup.length}
          disabled={busy}
        />
        <p class="muted small">They do not get messages from before now.</p>
        <div class="row">
          <button type="submit" class="primary" disabled={busy || selected.length === 0}>
            {busy ? "Adding…" : "Add"}
          </button>
          <button
            type="button"
            onclick={() => { adding = false; selected = []; }}
            disabled={busy}>Cancel</button>
        </div>
      </form>
    {/if}
  {/if}

  {#if error}<p class="error small">{error}</p>{/if}

  <ul>
    {#each group.members as m (m.signing_pk_hex)}
      <li>
        <div class="who">
          <span class="address">{m.address}</span>
          <span class="muted small">
            {memberNotes(m, now, unreachable.has(m.address)).join(", ")}
          </span>
        </div>
        {#if canEdit && !m.is_me && !m.has_left}
          {#if confirming === m.address}
            <div class="confirm">
              <span class="small">
                New messages to them stop once everyone has the new list. They
                keep what they already have.
              </span>
              <div class="row">
                <button
                  type="button"
                  class="danger"
                  onclick={() => change({ kind: "remove", address: m.address })}
                  disabled={busy}>Yes, remove</button>
                <button type="button" onclick={() => (confirming = null)} disabled={busy}>Cancel</button>
              </div>
            </div>
          {:else}
            <button
              type="button"
              onclick={() => (confirming = m.address)}
              disabled={busy}
              aria-label={`Remove ${m.address}`}>Remove</button>
          {/if}
        {/if}
      </li>
    {/each}
  </ul>

  {#if open}
    {#if confirming === THE_END}
      <p class="small">
        {group.owned
          ? "The group ends for everyone. People keep the messages they have."
          : "The others are told that you left. You keep the messages you have."}
      </p>
      <div class="row">
        <button type="button" class="danger" onclick={end} disabled={busy}>
          {group.owned ? "Yes, close it" : "Yes, leave"}
        </button>
        <button type="button" onclick={() => (confirming = null)} disabled={busy}>Cancel</button>
      </div>
    {:else}
      <button type="button" class="danger-text" onclick={() => (confirming = THE_END)} disabled={busy}>
        {group.owned ? "Close group" : "Leave group"}
      </button>
    {/if}
    {#if !group.owned}
      <p class="muted small">
        Only {group.owner} can add, remove or rename. If they lose their
        identity, nobody can: make a new group then.
      </p>
    {/if}
  {/if}
</Modal>

<style>
  ul {
    list-style: none;
    margin: 0.6rem 0 1rem;
    padding: 0;
  }
  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    padding: 0.5rem 0;
    border-bottom: 1px solid var(--border-soft);
  }
  .who {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1 1 200px;
  }
  .address {
    font-weight: 600;
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .confirm {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    flex-basis: 100%;
  }
  .row {
    display: flex;
    gap: 0.5rem;
  }
  .row input {
    flex: 1 1 auto;
    width: auto;
    min-width: 0;
  }
  .add {
    margin-top: 0.6rem;
  }
  .danger-text {
    color: var(--danger);
  }
</style>
