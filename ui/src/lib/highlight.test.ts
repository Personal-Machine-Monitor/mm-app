import { describe, expect, it } from "vitest";
import { highlight } from "./highlight";

const plain = (html: string) => html.replace(/<[^>]+>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");

describe("highlight", () => {
  it("colours shell", () => {
    expect(highlight('#!/bin/sh\nif [ "$x" = 1 ]; then echo $HOME # done\nfi', "sh")).toBe(
      '<span class="hl-c">#!/bin/sh</span>\n<span class="hl-k">if</span> [ <span class="hl-s">"$x"</span> = <span class="hl-n">1</span> ]; <span class="hl-k">then</span> echo <span class="hl-v">$HOME</span> <span class="hl-c"># done</span>\n<span class="hl-k">fi</span>',
    );
    expect(highlight("echo $# ${#a}", "sh")).toBe('echo <span class="hl-v">$#</span> <span class="hl-v">${#a}</span>');
  });

  it("colours PowerShell", () => {
    expect(highlight("<# a #>\nForEach ($h in $env:HOSTS) { 'it''s' }", "ps1")).toBe(
      '<span class="hl-c">&lt;# a #&gt;</span>\n<span class="hl-k">ForEach</span> (<span class="hl-v">$h</span> <span class="hl-k">in</span> <span class="hl-v">$env:HOSTS</span>) { <span class="hl-s">\'it\'\'s\'</span> }',
    );
  });

  it("escapes and keeps every character, even unfinished strings", () => {
    for (const [t, l] of [["<b>&</b> 'open", "sh"], ['"a\n<i>', "ps1"], ["@'\n<#", "ps1"]] as const) {
      const html = highlight(t, l);
      expect(html).not.toMatch(/<(b|i)>/);
      expect(plain(html)).toBe(t);
    }
  });
});
