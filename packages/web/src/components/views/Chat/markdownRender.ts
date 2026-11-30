import {
  descendants,
  getAttribute,
  parseHtml,
  setAttribute,
  type HtmlFragment,
} from "@squire/markdown/htmlTree";
import { sanitizeRichHtmlTree } from "@squire/markdown/richHTML";
import { enrichCodeTokens, md } from "@squire/markdown/syntax";
import type { MermaidDiagram } from "@squire/markdown/types";

import { blobAttachmentUrl } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";

export { LOCAL_PATH_ATTRIBUTE, CODE_BLOCK_ATTRIBUTE } from "@squire/markdown/syntax";

export async function prepareReplyMarkdown(
  source: string,
  device: DeviceId = LOCAL_DEVICE,
): Promise<void> {
  await prepareMarkdown([source], true, device);
}

/** An attachment path as Markdown records it: `/attachments/<sha256>`. */
const ATTACHMENT_PATH = /^\/attachments\/([a-f0-9]{64})$/;

/**
 * Attachments are served by the computer that recorded them. Rewrite `src` and `href` attributes
 * directly on the parsed AST so remote conversations resolve blobs through their owning computer.
 */
function scopeAttachmentsTree(fragment: HtmlFragment, device: DeviceId): HtmlFragment {
  if (device === LOCAL_DEVICE) return fragment;
  for (const element of descendants(fragment)) {
    for (const attr of ["src", "href"] as const) {
      const value = getAttribute(element, attr);
      if (value === null) continue;
      const match = ATTACHMENT_PATH.exec(value);
      if (match !== null) {
        setAttribute(element, attr, blobAttachmentUrl(device, match[1]));
      }
    }
  }
  return fragment;
}

/** Cache prepared ASTs for synchronous mounting. */
const CACHE_LIMIT = 80;
const cache = new Map<string, HtmlFragment>();

function store(key: string, tree: HtmlFragment): HtmlFragment {
  cache.set(key, tree);
  if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value!);
  return tree;
}

/**
 * Parse and sanitize code-free content synchronously; otherwise highlight first. Returns a
 * sanitized AST rendered directly by Retend without `dangerouslySetInnerHTML`.
 */
export function renderMarkdown(
  source: string,
  interactive = false,
  device: DeviceId = LOCAL_DEVICE,
): HtmlFragment | Promise<HtmlFragment> {
  const key = markdownKey(source, interactive, device);
  const cached = cache.get(key);
  if (cached !== undefined) {
    cache.delete(key);
    cache.set(key, cached);
    return cached;
  }

  const env = { interactive };
  const tokens = md.parse(source, env);
  const finish = (diagrams: Map<string, MermaidDiagram>) => {
    const html = md.renderer.render(tokens, md.options, env);
    const tree = interactive ? sanitizeRichHtmlTree(html, { diagrams }) : parseHtml(html);
    return store(key, scopeAttachmentsTree(tree, device));
  };
  if (!tokens.some((token) => token.type === "fence" || token.type === "code_block")) {
    return finish(new Map());
  }

  return (async () => {
    const diagrams = await enrichCodeTokens(tokens, interactive);
    return finish(diagrams);
  })();
}

/** Rendered AST depends on the computer: its attachments and file links belong there. */
function markdownKey(source: string, interactive: boolean, device: DeviceId) {
  return `${device}|${interactive ? "ui:" : "md:"}` + source;
}

/** Return cached AST synchronously, or undefined if preparation is incomplete. */
export function peekMarkdown(
  source: string,
  interactive = false,
  device: DeviceId = LOCAL_DEVICE,
): HtmlFragment | undefined {
  return cache.get(markdownKey(source, interactive, device));
}

/** Prepare a batch of Markdown strings so subsequent mounts render synchronously. */
export async function prepareMarkdown(
  sources: Iterable<string>,
  interactive = false,
  device: DeviceId = LOCAL_DEVICE,
): Promise<void> {
  const pending = [...new Set(sources)].filter(
    (source) => source !== "" && peekMarkdown(source, interactive, device) === undefined,
  );
  await Promise.all(
    pending.map(async (source) => {
      try {
        await renderMarkdown(source, interactive, device);
      } catch {
        // Keep preparing remaining items; failed items retry on mount.
      }
    }),
  );
}
