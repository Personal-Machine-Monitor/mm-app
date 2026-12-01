<script lang="ts">
  // A text box for a script, coloured: an ordinary textarea, its text see-through, over a coloured
  // copy of the same text. Typing, undo, selection and copy are the textarea's own.
  import { highlight } from "../lib/highlight";

  let {
    value = $bindable(""),
    lang,
    id,
    rows = 22,
  }: { value?: string; lang: "sh" | "ps1"; id?: string; rows?: number } = $props();

  let back: HTMLPreElement;
  // the trailing newline gives the copy the same last line as the textarea
  const html = $derived(highlight(value, lang) + "\n");

  function follow(e: Event) {
    const t = e.currentTarget as HTMLTextAreaElement;
    back.scrollTop = t.scrollTop;
    back.scrollLeft = t.scrollLeft;
  }
</script>

<div class="code-area">
  <!-- highlight() escapes the text -->
  <pre bind:this={back} aria-hidden="true">{@html html}</pre>
  <textarea {id} {rows} spellcheck="false" autocapitalize="off" autocomplete="off" bind:value onscroll={follow}></textarea>
</div>

<style>
  .code-area {
    position: relative;
    margin-bottom: 10px;
    border-radius: 6px;
    background: var(--surface);
  }
  pre,
  textarea {
    box-sizing: border-box;
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
    line-height: 1.5;
    tab-size: 4;
    white-space: pre;
    overflow-wrap: normal;
    letter-spacing: normal;
  }
  pre {
    position: absolute;
    inset: 0;
    /* the same scrollbars as the textarea, so both scroll the same distance */
    overflow: auto;
    color: var(--text);
    pointer-events: none;
  }
  textarea {
    position: relative;
    display: block;
    width: 100%;
    resize: vertical;
    overflow: auto;
    background: transparent;
    color: transparent;
    caret-color: var(--text);
  }
  textarea::selection {
    color: transparent;
    background: var(--accent-soft);
  }
</style>
