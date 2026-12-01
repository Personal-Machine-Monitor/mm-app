// Colours a shell or PowerShell script for display: comments, strings, variables, keywords and
// numbers. ponytail: one regex per language, not a parser; a string inside a comment or a
// variable inside a string isn't picked out. Use a real highlighter if that ever matters.

const SH =
  /((?:^|(?<=\s))#.*)|('[^']*'?|"(?:\\[\s\S]|[^"\\])*"?)|(\$(?:\{[^}]*\}|[A-Za-z_]\w*|[0-9#?@*$!-]))|\b(if|then|else|elif|fi|for|while|until|do|done|case|esac|in|function|return|exit|local|set|export|shift|break|continue|readonly)\b|\b(\d+(?:\.\d+)?)\b/gm;
const PS =
  /(<#[\s\S]*?(?:#>|(?![\s\S]))|(?:^|(?<=\s))#.*)|(@'[\s\S]*?(?:'@|(?![\s\S]))|@"[\s\S]*?(?:"@|(?![\s\S]))|'(?:''|[^'])*'?|"(?:`[\s\S]|[^"`])*"?)|(\$(?:\{[^}]*\}|(?:env:)?\w+))|\b(if|else|elseif|foreach|for|while|do|until|switch|function|param|return|exit|try|catch|finally|throw|break|continue|in)\b|\b(\d+(?:\.\d+)?)\b/gim;
const KIND = ["c", "s", "v", "k", "n"]; // comment, string, variable, keyword, number

const escape = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

/** The script as HTML: escaped text with <span class="hl-…"> around what's coloured. */
export function highlight(text: string, lang: "sh" | "ps1"): string {
  const re = lang === "ps1" ? PS : SH;
  let out = "";
  let at = 0;
  for (const m of text.matchAll(re)) {
    const kind = KIND[m.slice(1).findIndex((g) => g !== undefined)];
    out += escape(text.slice(at, m.index)) + `<span class="hl-${kind}">${escape(m[0])}</span>`;
    at = m.index + m[0].length;
  }
  return out + escape(text.slice(at));
}
