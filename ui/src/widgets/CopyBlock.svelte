<script lang="ts">
  // Text to paste somewhere else (a command, a file), with a Copy button.
  let { text, label }: { text: string; label: string } = $props();
  let copied = $state("");

  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      copied = "Copied";
    } catch {
      copied = "Couldn't copy: select the text instead";
    }
    setTimeout(() => (copied = ""), 2000);
  }
</script>

<div class="block">
  <pre aria-label={label}>{text}</pre>
  <button type="button" onclick={copy}>{copied || "Copy"}</button>
</div>

<style>
  .block {
    position: relative;
    margin: 6px 0 14px;
  }
  pre {
    margin: 0;
    padding: 10px 12px;
    padding-right: 80px;
    max-height: 320px;
    overflow: auto;
    border-radius: 6px;
    background: var(--bg);
    font-size: 12px;
    line-height: 1.5;
    white-space: pre;
  }
  button {
    position: absolute;
    top: 6px;
    right: 6px;
    padding: 3px 10px;
    font-size: 12px;
  }
</style>
