<script lang="ts">
  import { contacts } from "$lib/stores/contacts";
  import { addressKey } from "$lib/stores/conversations";

  let {
    selected = $bindable(),
    exclude = [],
    max,
    disabled = false,
  }: {
    selected: string[];
    /** Addresses that are in the group already. */
    exclude?: string[];
    /** How many can be picked. */
    max: number;
    disabled?: boolean;
  } = $props();

  let query = $state("");

  // Not `bind:group`: that forgets people the search has hidden.
  function toggle(address: string, on: boolean) {
    const others = selected.filter((a) => a !== address);
    selected = on ? [...others, address] : others;
  }

  const available = $derived.by(() => {
    const taken = new Set(exclude.map((a) => a.toLowerCase()));
    return $contacts.map(addressKey).filter((a) => !taken.has(a));
  });
  const shown = $derived(
    available.filter((a) => a.includes(query.trim().toLowerCase())),
  );
</script>

{#if available.length === 0}
  <p class="muted small">
    {exclude.length === 0
      ? "You have no contacts yet. Add one first."
      : "All your contacts are in this group."}
  </p>
{:else}
  {#if available.length > 8}
    <input
      type="text"
      bind:value={query}
      placeholder="Search contacts"
      aria-label="Search contacts"
      {disabled}
    />
  {/if}
  <ul>
    {#each shown as address (address)}
      <li>
        <label>
          <input
            type="checkbox"
            checked={selected.includes(address)}
            onchange={(e) => toggle(address, e.currentTarget.checked)}
            disabled={disabled ||
              (selected.length >= max && !selected.includes(address))}
          />
          <span>{address}</span>
        </label>
      </li>
    {:else}
      <li class="muted small">No matching contacts.</li>
    {/each}
  </ul>
  <p class="muted small">{selected.length} of {max} picked</p>
{/if}

<style>
  ul {
    list-style: none;
    padding: 0;
    margin: 0.4rem 0;
    max-height: 220px;
    overflow-y: auto;
  }
  label {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 0.6rem;
    min-height: 40px;
    margin: 0;
    padding: 0 0.4rem;
    border-radius: 6px;
    cursor: pointer;
  }
  label:hover {
    background: var(--accent-softer);
  }
  input[type="checkbox"] {
    width: auto;
    min-height: 0;
    margin: 0;
    flex-shrink: 0;
  }
  span {
    color: var(--text);
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0.25rem 0 0.6rem;
  }
</style>
