<script lang="ts">
  import { onDestroy } from "svelte";
  import { errorText } from "$lib/api";
  import ContactChecklist from "$lib/components/ContactChecklist.svelte";
  import Modal from "$lib/components/Modal.svelte";
  import { MAX_GROUP_PEOPLE, createGroup } from "$lib/stores/groups";

  let {
    onclose,
    oncreated,
  }: { onclose: () => void; oncreated: (groupId: string) => void } = $props();

  let name = $state("");
  let selected = $state<string[]>([]);
  let busy = $state(false);
  let error = $state("");

  // Closing the dialog does not stop the group from being made, but it must
  // not pull the user out of the chat they went to.
  let closed = false;
  onDestroy(() => (closed = true));

  async function create() {
    error = "";
    busy = true;
    try {
      const id = await createGroup(name.trim(), selected);
      if (id && !closed) oncreated(id);
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="New group" {onclose}>
  <form onsubmit={(e) => { e.preventDefault(); void create(); }}>
    <label>
      <span>Name</span>
      <input type="text" bind:value={name} maxlength="64" disabled={busy} />
    </label>
    <p class="heading">Who is in it</p>
    <ContactChecklist bind:selected max={MAX_GROUP_PEOPLE - 1} disabled={busy} />
    <ul class="facts muted small">
      <li>Only you can add, remove or rename. If you lose this identity, nobody can.</li>
      <li>Everyone sees the name and who is in the group.</li>
      <li>Servers cannot read it, but they may guess that you are a group.</li>
    </ul>
    {#if error}<p class="error small">{error}</p>{/if}
    <button
      type="submit"
      class="primary"
      disabled={busy || !name.trim() || selected.length === 0}
    >
      {busy ? "Making…" : "Make group"}
    </button>
  </form>
</Modal>

<style>
  .heading {
    margin: 0.8rem 0 0.2rem;
    font-size: 13px;
    font-weight: 600;
  }
  .facts {
    margin: 0 0 0.8rem;
    padding-left: 1.1rem;
  }
  button {
    width: 100%;
  }
</style>
