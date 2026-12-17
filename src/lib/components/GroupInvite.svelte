<script lang="ts">
  import { onDestroy } from "svelte";
  import { errorText, type GroupView } from "$lib/api";
  import { changeGroup } from "$lib/stores/groups";

  let { group, onjoined }: { group: GroupView; onjoined: () => void } = $props();

  let busy = $state(false);
  let error = $state("");

  // The user went to another page before the answer was saved.
  let gone = false;
  onDestroy(() => (gone = true));

  async function answer(kind: "join" | "ignore") {
    error = "";
    busy = true;
    try {
      const done = await changeGroup(group.group_id_hex, { kind });
      if (done && kind === "join" && !gone) onjoined();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<div class="name">{group.name}</div>
<p class="small">
  <strong>{group.owner}</strong> made this group and added you. They are not one
  of your contacts.
</p>
<p class="muted small">
  In it: {group.members.filter((m) => !m.is_me && !m.has_left).map((m) => m.address).join(", ")}.
  If you join, they can all write to you here.
</p>
{#if error}<p class="error small">{error}</p>{/if}
<div class="actions">
  <button type="button" onclick={() => answer("ignore")} disabled={busy}>Ignore</button>
  <button type="button" class="primary" onclick={() => answer("join")} disabled={busy}>Join</button>
</div>

<style>
  .name {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0.4rem 0;
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12.5px;
  }
  .actions {
    display: flex;
    gap: 0.5rem;
    justify-content: flex-end;
  }
</style>
