// An in-page yes/no question, in place of window.confirm: the desktop app's webview (WKWebView on
// macOS) doesn't implement confirm() and quietly answers no, so anything behind one never ran.

/** Shows `message` with `yes` and Cancel; resolves true only for `yes`. Escape cancels. */
export function ask(message: string, yes = "OK", danger = false): Promise<boolean> {
  const dialog = document.createElement("dialog");
  dialog.className = "ask";
  const text = document.createElement("p");
  text.textContent = message;
  const buttons = document.createElement("div");
  buttons.className = "ask-buttons";
  const cancel = document.createElement("button");
  cancel.textContent = "Cancel";
  const ok = document.createElement("button");
  ok.textContent = yes;
  if (danger) ok.className = "danger";
  buttons.append(cancel, ok);
  dialog.append(text, buttons);
  document.body.append(dialog);
  return new Promise((resolve) => {
    let answer = false;
    ok.onclick = () => ((answer = true), dialog.close());
    cancel.onclick = () => dialog.close();
    dialog.onclose = () => (dialog.remove(), resolve(answer));
    dialog.showModal();
    cancel.focus(); // Enter on a stray key press shouldn't delete anything
  });
}
