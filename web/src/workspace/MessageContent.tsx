import MarkdownIt from "markdown-it";
import hljs from "highlight.js/lib/core";
import javascript from "highlight.js/lib/languages/javascript";
import typescript from "highlight.js/lib/languages/typescript";
import rust from "highlight.js/lib/languages/rust";
import python from "highlight.js/lib/languages/python";
import bash from "highlight.js/lib/languages/bash";
import json from "highlight.js/lib/languages/json";
import css from "highlight.js/lib/languages/css";
import xml from "highlight.js/lib/languages/xml";
import { createMemo } from "solid-js";

for (const [name, grammar] of Object.entries({ javascript, typescript, rust, python, bash, json, css, xml })) {
  hljs.registerLanguage(name, grammar);
}

const markdown = new MarkdownIt({
  html: false,
  breaks: true,
  linkify: true,
  highlight(code, language) {
    if (!language || !hljs.getLanguage(language)) return "";
    try { return hljs.highlight(code, { language, ignoreIllegals: true }).value; }
    catch { return ""; }
  },
}).disable("image");

// Message rendering never loads arbitrary remote assets. Only explicitly opened
// HTTP(S) links are active; previews and embedded media are a later feature.
markdown.validateLink = url => /^https?:\/\//i.test(url);
markdown.renderer.rules.link_open = (tokens, index, options, _env, renderer) => {
  tokens[index].attrSet("target", "_blank");
  tokens[index].attrSet("rel", "noopener noreferrer");
  return renderer.renderToken(tokens, index, options);
};

const escapeHtml = markdown.utils.escapeHtml;
markdown.renderer.rules.text = (tokens,index) => {
  const text=tokens[index].content;
  const expression=/(^|[\s([{>,])(@[a-zA-Z0-9_.-]{1,32})/g;
  let cursor=0;let output="";
  for(const match of text.matchAll(expression)) {
    const start=(match.index??0)+match[1].length;
    output+=escapeHtml(text.slice(cursor,start))+`<span class="message-mention">${escapeHtml(match[2])}</span>`;
    cursor=start+match[2].length;
  }
  return output+escapeHtml(text.slice(cursor));
};

export function MessageContent(props: { text: string; class?: string }) {
  const rendered = createMemo(() => markdown.render(props.text));
  return <div class={`message-content ${props.class ?? ""}`} innerHTML={rendered()} />;
}
