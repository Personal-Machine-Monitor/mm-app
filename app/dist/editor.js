// The config editor's page (app/src/editor.rs does the reading, checking and saving).
"use strict";

const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args);
const $ = (id) => document.getElementById(id);
const text = $("text"), back = $("back"), note = $("note"), save = $("save"), revert = $("revert");
let saved = ""; // the file as last read or written
let problem = null;
let checking = 0;

// TOML colours: comments, strings, [tables], keys, numbers and true/false. ponytail: one regex,
// not a parser; it only colours, the check below is the real one.
const TOML =
  /(#.*)|("""[\s\S]*?(?:"""|(?![\s\S]))|'''[\s\S]*?(?:'''|(?![\s\S]))|"(?:\\.|[^"\\\n])*"?|'[^'\n]*'?)|(^[ \t]*\[\[?[^\]\n]*\]?\]?)|(^[ \t]*[\w.-]+(?=[ \t]*=))|\b(true|false|-?\d[\d_]*(?:\.\d+)?)\b/gm;
const KIND = ["c", "s", "t", "k", "n"];
const escape = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

function colour(src) {
  let out = "", at = 0;
  for (const m of src.matchAll(TOML)) {
    const kind = KIND[m.slice(1).findIndex((g) => g !== undefined)];
    out += escape(src.slice(at, m.index)) + `<span class="${kind}">${escape(m[0])}</span>`;
    at = m.index + m[0].length;
  }
  return out + escape(src.slice(at)) + "\n"; // the textarea's last line
}

function show(msg, kind = "") {
  note.textContent = msg;
  note.className = kind;
}

function update() {
  back.innerHTML = colour(text.value);
  const changed = text.value !== saved;
  revert.disabled = !changed;
  save.disabled = !changed || problem !== null;
}

async function check() {
  const n = ++checking;
  const p = await invoke("config_check", { text: text.value }).catch(String);
  if (n !== checking) return; // typed again since
  problem = p;
  if (p) show(p, "bad");
  else show(text.value === saved ? "" : "Unsaved changes.", "");
  update();
}

let timer;
text.addEventListener("input", () => {
  update();
  clearTimeout(timer);
  timer = setTimeout(check, 250);
});
text.addEventListener("scroll", () => {
  back.scrollTop = text.scrollTop;
  back.scrollLeft = text.scrollLeft;
});
// Tab indents rather than leaving the box (and stays undoable)
text.addEventListener("keydown", (e) => {
  if (e.key === "Tab" && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
    e.preventDefault();
    document.execCommand("insertText", false, "  ");
  }
  if ((e.metaKey || e.ctrlKey) && e.key === "s") {
    e.preventDefault();
    if (!save.disabled) save.click();
  }
});

async function load() {
  try {
    const f = await invoke("config_load");
    $("path").textContent = f.path;
    $("admin").hidden = !f.admin;
    saved = f.text;
    text.value = f.text;
    problem = null;
    show(f.text ? "" : "There's no config file yet: mm-core uses its defaults. Saving creates one.");
    update();
  } catch (e) {
    show(String(e), "bad");
  }
}

revert.addEventListener("click", load);

save.addEventListener("click", async () => {
  save.disabled = revert.disabled = true;
  const sent = text.value;
  show("Saving…");
  try {
    await invoke("config_save", { text: sent });
  } catch (e) {
    show(String(e), "bad");
    update();
    return;
  }
  saved = sent;
  update();
  show("Saved. Checking that mm-core picked it up…");
  // mm-core looks every 3 s and waits 1 s for the file to settle
  setTimeout(async () => {
    if (text.value !== sent) return; // edited again since: don't talk about the old one
    try {
      const p = await invoke("config_status");
      if (p) show(`Saved, but mm-core kept its previous settings, because:\n${p}`, "bad");
      else show("Saved. mm-core is running with it.", "good");
    } catch (e) {
      show(`Saved. ${e}, so it couldn't say whether it picked it up.`, "bad");
    }
  }, 7000);
});

load();
