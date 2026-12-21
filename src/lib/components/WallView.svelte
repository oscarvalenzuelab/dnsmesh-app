<script lang="ts">
  import { onDestroy, type Snippet } from "svelte";
  import { activeIdentity } from "$lib/stores/identity";
  import {
    wallFeed,
    wallPolicy,
    wallError,
    wallEmpty,
    wallDraft,
    wallConfirming,
    loadWall,
    postToWall,
    deleteFromWall,
    charCount,
    canPost,
    wallShowsOnHome,
  } from "$lib/stores/wall";

  // With a fallback, the wall shows only once the node has answered that it
  // has one; until then, and for a node without a wall or one that could not
  // be reached, the fallback shows instead. The home screen uses this.
  let { fallback }: { fallback?: Snippet } = $props();

  // The draft and the post id whose delete was clicked once (a second click
  // deletes; `window.confirm` answers "no" unasked in the Tauri webview) live
  // in the store, which drops them on every identity switch or lock.
  let posting = $state<boolean>(false);
  let deleting = $state<string>("");

  // Reload whenever an identity is unlocked that is not the one last loaded;
  // locking forgets it, so unlocking the same identity again reloads too.
  let loadedFor: string | undefined;
  $effect(() => {
    const name = $activeIdentity?.username;
    if (!name) {
      loadedFor = undefined;
      return;
    }
    if (name !== loadedFor) {
      loadedFor = name;
      wallError.set(null);
      void loadWall();
    }
  });

  async function submit() {
    if (posting || !canPost($wallPolicy, $wallDraft)) return;
    posting = true;
    try {
      // The store clears the draft if it is still the text that went out.
      await postToWall($wallDraft);
    } finally {
      posting = false;
    }
  }

  async function remove(id: string) {
    keptFrom = "";
    if ($wallConfirming !== id) {
      wallConfirming.set(id);
      return;
    }
    wallConfirming.set("");
    deleting = id;
    try {
      await deleteFromWall(id);
    } finally {
      deleting = "";
    }
  }

  // The trash button is replaced by the confirm buttons and back again, so
  // keyboard focus follows the swap instead of falling to the page.
  // `keptFrom` is the post whose delete was just called off with ✕, so its
  // trash button takes the focus back; no other trash button grabs it.
  let keptFrom = $state<string>("");
  // A delete left half-confirmed must not come back armed, with the focus on
  // Delete, the next time the wall is shown.
  onDestroy(() => wallConfirming.set(""));
  function focusOnMount(node: HTMLElement, when: boolean = true) {
    if (when) node.focus();
  }

  // `author` is user@domain: the name is shown big, the domain in the line
  // under the post.
  function nameOf(author: string): string {
    const at = author.lastIndexOf("@");
    return at > 0 ? author.slice(0, at) : author;
  }
  function domainOf(author: string): string {
    const at = author.lastIndexOf("@");
    return at > 0 ? author.slice(at + 1) : "";
  }
  // The same author always gets the same colour.
  const AVATAR_COLOURS = ["#2563eb", "#7c3aed", "#db2777", "#dc2626", "#ea580c", "#16a34a", "#0d9488", "#4f46e5"];
  function avatarColour(author: string): string {
    let h = 0;
    for (const ch of author) h = (h * 31 + ch.codePointAt(0)!) >>> 0;
    return AVATAR_COLOURS[h % AVATAR_COLOURS.length];
  }

  function relativeTime(ts: number): string {
    const secs = Math.max(0, Math.floor(Date.now() / 1000 - ts));
    if (secs < 60) return "just now";
    const mins = Math.floor(secs / 60);
    if (mins < 60) return `${mins} min ago`;
    const hours = Math.floor(mins / 60);
    if (hours < 24) return hours === 1 ? "1 hour ago" : `${hours} hours ago`;
    const days = Math.floor(hours / 24);
    if (days < 30) return days === 1 ? "1 day ago" : `${days} days ago`;
    return new Date(ts * 1000).toLocaleDateString([], {
      year: "numeric",
      month: "short",
      day: "numeric",
    });
  }
</script>

{#if fallback && !$wallShowsOnHome}
  {@render fallback()}
{:else}
  <section class="wall">
    <header class="page-header">
      <h1>Public wall</h1>
    </header>

    {#if !$activeIdentity}
      <p class="muted">Unlock an identity to use the public wall.</p>
    {:else}
      {#if !$wallPolicy && !$wallError}
        <p class="muted small">Loading…</p>
      {:else if $wallPolicy && !$wallPolicy.available}
        <p class="muted">Your node does not have a public wall yet.</p>
      {:else if $wallPolicy && $wallPolicy.allowed === false}
        <p class="muted">
          Your node does not let you post to the public wall. You can still read
          it.
        </p>
      {:else if $wallPolicy}
        <form
          class="composer"
          onsubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <p class="warn small">Anyone can read this.</p>
          <textarea
            aria-label="Write a public post"
            rows="3"
            bind:value={$wallDraft}
            placeholder="Say something to everyone…"
            disabled={posting}
          ></textarea>
          <div class="composer-row">
            <span
              class="small"
              class:over={charCount($wallDraft) > $wallPolicy.max_chars}
            >
              {charCount($wallDraft)} / {$wallPolicy.max_chars}
            </span>
            {#if $wallPolicy.remaining !== null}
              <span class="muted small">{$wallPolicy.remaining} posts left today</span>
            {/if}
            <button
              type="submit"
              class="primary"
              disabled={posting || !canPost($wallPolicy, $wallDraft)}
            >
              {posting ? "Posting…" : "Post"}
            </button>
          </div>
        </form>
      {/if}

      {#if $wallError}
        <p class="error small" role="alert">{$wallError}</p>
      {/if}

      {#if $wallEmpty}
        <p class="muted small">Nothing on the wall yet.</p>
      {:else if $wallFeed.length > 0}
        <ul class="feed">
          {#each $wallFeed as p (`${p.author}/${p.id}`)}
            <li class="post">
              <span
                class="avatar"
                style:background={avatarColour(p.author)}
                aria-hidden="true"
              >{[...nameOf(p.author)][0]?.toUpperCase() ?? "?"}</span>
              <div class="post-body">
                <div class="author">{nameOf(p.author)}</div>
                <p class="text">{p.text}</p>
                <div class="post-meta">
                  <span title={new Date(p.ts * 1000).toLocaleString()}>{relativeTime(p.ts)}</span>
                  {#if domainOf(p.author)}
                    <span>from {domainOf(p.author)}</span>
                  {/if}
                  {#if p.mine}
                    {#if deleting === p.id}
                      <span>Deleting…</span>
                    {:else if $wallConfirming === p.id}
                      <span class="confirm-q">Delete this post?</span>
                      <button
                        type="button"
                        class="link danger-link"
                        use:focusOnMount
                        onclick={() => remove(p.id)}
                      >Yes, delete</button>
                      <button
                        type="button"
                        class="link"
                        aria-label="Keep this post"
                        onclick={() => {
                          keptFrom = p.id;
                          wallConfirming.set("");
                        }}
                      >Keep</button>
                    {:else}
                      <button
                        type="button"
                        class="link"
                        aria-label="Delete this post"
                        use:focusOnMount={keptFrom === p.id}
                        onclick={() => remove(p.id)}
                      >Delete</button>
                    {/if}
                  {/if}
                </div>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .page-header {
    margin-bottom: 1rem;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
  }
  .composer {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    margin-bottom: 1rem;
  }
  .composer p {
    margin: 0;
  }
  textarea {
    width: 100%;
    resize: vertical;
    box-sizing: border-box;
  }
  .composer-row {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }
  .composer-row button {
    margin-left: auto;
  }
  .over {
    color: var(--danger, #c0392b);
  }
  .feed {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.75rem;
  }
  .post {
    display: flex;
    align-items: flex-start;
    gap: 0.7rem;
    padding: 0.7rem 0.8rem;
    border: 1px solid var(--border, rgba(128, 128, 128, 0.3));
    border-radius: 8px;
  }
  .avatar {
    flex: none;
    width: 40px;
    height: 40px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: #fff;
    font-weight: 700;
    font-size: 17px;
  }
  .post-body {
    flex: 1;
    min-width: 0;
  }
  .author {
    font-weight: 700;
    overflow-wrap: anywhere;
  }
  .text {
    margin: 0.2rem 0 0.35rem;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .post-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.15rem 0.6rem;
    font-size: 12px;
    color: var(--muted, #888);
    overflow-wrap: anywhere;
  }
  .post-meta > span {
    min-width: 0;
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    min-height: 0;
    font: inherit;
    color: var(--muted, #888);
    text-decoration: underline;
    cursor: pointer;
  }
  .link:hover,
  .link:focus-visible {
    color: var(--text-strong, inherit);
  }
  .danger-link {
    color: var(--danger, #c0392b);
    font-weight: 600;
  }
  .confirm-q {
    color: var(--text-strong, inherit);
  }
</style>
