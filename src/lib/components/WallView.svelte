<script lang="ts">
  import { onDestroy, onMount, tick, type Snippet } from "svelte";
  import { goto } from "$app/navigation";
  import { errorText } from "$lib/api";
  import { activeIdentity } from "$lib/stores/identity";
  import { contacts } from "$lib/stores/contacts";
  import {
    wallFeed,
    wallPolicy,
    wallError,
    wallEmpty,
    wallDraft,
    wallConfirming,
    loadWall,
    refreshWall,
    postToWall,
    deleteFromWall,
    charCount,
    canPost,
    wallShowsOnHome,
    isContact,
    withMention,
    contactFor,
    wallSession,
  } from "$lib/stores/wall";

  // With a fallback, the wall shows only once the node has answered that it
  // has one; until then, and for a node without a wall or one that could not
  // be reached, the fallback shows instead. The home screen uses this.
  // `onMessage` opens a chat with an address; without it, the chat screen
  // is opened with that contact.
  let {
    fallback,
    onMessage,
  }: { fallback?: Snippet; onMessage?: (address: string) => void } = $props();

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

  // Look for new posts once a minute while the wall is on screen, and as
  // soon as the window is shown or brought to the front again. Opening the
  // wall loads it anyway.
  const WALL_REFRESH_MS = 60_000;
  onMount(() => {
    const refreshIfShown = () => {
      if (document.visibilityState === "visible") void refreshWall();
    };
    const handle = setInterval(refreshIfShown, WALL_REFRESH_MS);
    document.addEventListener("visibilitychange", refreshIfShown);
    window.addEventListener("focus", refreshIfShown);
    return () => {
      clearInterval(handle);
      document.removeEventListener("visibilitychange", refreshIfShown);
      window.removeEventListener("focus", refreshIfShown);
    };
  });

  // New posts go on top. For a reader scrolled down the feed, keep the post
  // they are looking at where it is instead of pushing it down the screen.
  let feedEl = $state<HTMLUListElement | null>(null);
  function scrollParent(el: HTMLElement): HTMLElement {
    for (let p = el.parentElement; p; p = p.parentElement) {
      const overflow = getComputedStyle(p).overflowY;
      if ((overflow === "auto" || overflow === "scroll") && p.scrollHeight > p.clientHeight) {
        return p;
      }
    }
    return (document.scrollingElement as HTMLElement | null) ?? document.documentElement;
  }
  $effect.pre(() => {
    void $wallFeed;
    const list = feedEl;
    if (!list) return;
    const parent = scrollParent(list);
    if (parent.scrollTop <= 0) return;
    const parentTop =
      parent === document.scrollingElement ? 0 : parent.getBoundingClientRect().top;
    // Every post from the first one in view down, so the first that is
    // still there after the update can be put back, even if others went.
    const items = Array.from(list.children) as HTMLElement[];
    const first = items.findIndex((li) => li.getBoundingClientRect().bottom > parentTop);
    if (first < 0) return;
    const marks = items
      .slice(first)
      .map((li) => ({ key: li.dataset.key, top: li.getBoundingClientRect().top }));
    void tick().then(() => {
      const now = new Map(
        (Array.from(list.children) as HTMLElement[]).map((li) => [li.dataset.key, li]),
      );
      const mark = marks.find((m) => now.has(m.key));
      const again = mark && now.get(mark.key);
      if (mark && again) parent.scrollTop += again.getBoundingClientRect().top - mark.top;
    });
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

  // The post whose author card is open, the post whose author is being added
  // or messaged, and why the last such step failed (shown on that post).
  let cardFor = $state<string>("");
  let workingOn = $state<string>("");
  let working = $state<"add" | "open" | "">("");
  let actionError = $state<{ post: string; text: string } | null>(null);
  // None of it belongs to the next identity.
  $effect(() => {
    void $activeIdentity?.username;
    cardFor = "";
    actionError = null;
    workingOn = "";
    working = "";
  });
  let composerEl = $state<HTMLTextAreaElement | null>(null);

  function postKey(p: { author: string; id: string }): string {
    return `${p.author}/${p.id}`;
  }

  function toggleCard(key: string) {
    cardFor = cardFor === key ? "" : key;
    actionError = null;
  }

  // Add the author to contacts if needed; with `open`, then open a chat.
  async function reachAuthor(key: string, author: string, open: boolean) {
    if (workingOn) return;
    const start = wallSession();
    workingOn = key;
    working = open ? "open" : "add";
    actionError = null;
    try {
      const address = await contactFor(author);
      // Open nothing for an identity that is no longer the one clicked for.
      if (address && open && wallSession() === start) {
        if (onMessage) onMessage(address);
        else void goto(`/?contact=${encodeURIComponent(address)}`);
      }
    } catch (err) {
      if (wallSession() === start) actionError = { post: key, text: errorText(err) };
    } finally {
      // A newer identity may have started its own step meanwhile.
      if (wallSession() === start) {
        workingOn = "";
        working = "";
      }
    }
  }

  async function replyOnWall(author: string) {
    wallDraft.set(withMention($wallDraft, author));
    await tick();
    if (composerEl) {
      composerEl.scrollIntoView({ block: "nearest" });
      composerEl.focus();
      const end = composerEl.value.length;
      composerEl.setSelectionRange(end, end);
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
            bind:this={composerEl}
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
        <ul class="feed" bind:this={feedEl}>
          {#each $wallFeed as p (`${p.author}/${p.id}`)}
            <li class="post" data-key={postKey(p)}>
              {#if p.mine}
                <span
                  class="avatar"
                  style:background={avatarColour(p.author)}
                  aria-hidden="true"
                >{[...nameOf(p.author)][0]?.toUpperCase() ?? "?"}</span>
              {:else}
                <button
                  type="button"
                  class="avatar avatar-button"
                  style:background={avatarColour(p.author)}
                  aria-label={`About ${p.author}`}
                  aria-expanded={cardFor === postKey(p)}
                  onclick={() => toggleCard(postKey(p))}
                >{[...nameOf(p.author)][0]?.toUpperCase() ?? "?"}</button>
              {/if}
              <div class="post-body">
                {#if p.mine}
                  <div class="author">{nameOf(p.author)}</div>
                {:else}
                  <button
                    type="button"
                    class="author author-button"
                    aria-expanded={cardFor === postKey(p)}
                    onclick={() => toggleCard(postKey(p))}
                  >{nameOf(p.author)}</button>
                  {#if cardFor === postKey(p)}
                    <div class="card">
                      <span class="card-address">{p.author}</span>
                      <div class="card-actions">
                        {#if isContact($contacts, p.author)}
                          <span class="muted small">✓ In your contacts</span>
                        {:else}
                          <button
                            type="button"
                            disabled={workingOn !== ""}
                            onclick={() => reachAuthor(postKey(p), p.author, false)}
                          >{workingOn === postKey(p) && working === "add" ? "Adding…" : "Add to contacts"}</button>
                        {/if}
                        <button
                          type="button"
                          disabled={workingOn !== ""}
                          onclick={() => reachAuthor(postKey(p), p.author, true)}
                        >Message</button>
                      </div>
                    </div>
                  {/if}
                {/if}
                <p class="text">{p.text}</p>
                <div class="post-meta">
                  <span title={new Date(p.ts * 1000).toLocaleString()}>{relativeTime(p.ts)}</span>
                  {#if domainOf(p.author)}
                    <span>from {domainOf(p.author)}</span>
                  {/if}
                  {#if !p.mine}
                    {#if $wallPolicy?.available && $wallPolicy.allowed !== false}
                      <button
                        type="button"
                        class="link"
                        aria-label={`Reply to ${p.author} on the wall`}
                        onclick={() => replyOnWall(p.author)}
                      >Reply on wall</button>
                    {/if}
                    <button
                      type="button"
                      class="link"
                      aria-label={`Reply to ${p.author} privately`}
                      disabled={workingOn !== ""}
                      onclick={() => reachAuthor(postKey(p), p.author, true)}
                    >{workingOn === postKey(p) && working === "open" ? "Opening…" : "Reply privately"}</button>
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
                {#if actionError?.post === postKey(p)}
                  <p class="error small" role="alert">{actionError.text}</p>
                {/if}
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
  .avatar-button {
    border: none;
    padding: 0;
    min-height: 0;
    cursor: pointer;
  }
  .author-button {
    display: block;
    background: none;
    border: none;
    padding: 0;
    min-height: 0;
    font: inherit;
    font-weight: 700;
    color: inherit;
    text-align: left;
    cursor: pointer;
  }
  .author-button:hover,
  .author-button:focus-visible {
    text-decoration: underline;
  }
  .card {
    margin: 0.35rem 0;
    padding: 0.5rem 0.6rem;
    border: 1px solid var(--border, rgba(128, 128, 128, 0.3));
    border-radius: 6px;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }
  .card-address {
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .card-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
  }
  .post-body .error {
    margin: 0.35rem 0 0;
  }
  .confirm-q {
    color: var(--text-strong, inherit);
  }
</style>
