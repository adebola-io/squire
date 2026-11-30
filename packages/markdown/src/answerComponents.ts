import {
  append,
  createNode,
  descendants,
  elementChildren,
  getAttribute,
  HTML_NS,
  remove,
  replaceWith,
  setAttribute,
  type HtmlParent,
} from "./htmlTree";
import { isRichIcon } from "./richIcons";
import { ACCENT_TONES } from "./richPalette";

const SEMANTIC_TONES = ["neutral", "success", "warning", "error", "info"] as const;
const TEXT_TONES = [...SEMANTIC_TONES, "muted", ...ACCENT_TONES] as const;

const CALLOUT_ICONS: Record<string, string> = {
  info: "info",
  success: "check",
  warning: "warning",
  error: "alert-circle",
};

/**
 * Declarative answer components. Props are small named choices, not JS or CSS.
 * Resolved to inert HTML here; a native renderer can consume the same vocabulary.
 */
const COMPONENTS: Record<string, { tag: string; className: string; props: readonly string[] }> = {
  box: { tag: "div", className: "ui-box", props: ["border", "padding"] },
  row: { tag: "div", className: "ui-row", props: ["gap", "align", "justify", "wrap"] },
  column: { tag: "div", className: "ui-column", props: ["gap", "align"] },
  grid: { tag: "div", className: "ui-grid", props: ["columns", "gap", "align"] },
  icon: { tag: "span", className: "ui-icon ui-component-icon", props: ["size"] },
  "squire-image": { tag: "img", className: "ui-component-image", props: ["size"] },
  badge: { tag: "span", className: "ui-component-badge", props: ["tone", "size"] },
  text: { tag: "span", className: "ui-text", props: ["tone"] },
  callout: { tag: "div", className: "ui-callout", props: ["tone"] },
  stat: { tag: "div", className: "ui-stat", props: ["tone"] },
  progress: { tag: "div", className: "ui-progress", props: ["tone"] },
  items: { tag: "section", className: "ui-recommendations", props: [] },
  item: { tag: "article", className: "ui-recommendation", props: [] },
};

const PROPS: Record<string, readonly string[]> = {
  gap: ["0", "1", "2", "3", "4"],
  padding: ["0", "1", "2", "3", "4"],
  columns: ["2", "3", "4"],
  align: ["start", "center", "end"],
  justify: ["start", "center", "end", "between"],
  tone: TEXT_TONES,
  size: ["sm", "md", "lg"],
  border: ["true"],
  wrap: ["true"],
};

function normalizeTone(raw: string | null, allowed: readonly string[]): string | null {
  if (!raw) return null;
  const value = raw.trim().toLowerCase();
  const canonical = value === "danger" ? "error" : value;
  return allowed.includes(canonical) ? canonical : null;
}

function createIconSpan(name: string): ReturnType<typeof createNode> {
  const icon = createNode("span", "ui-icon ui-component-icon");
  setAttribute(icon, "data-icon", name);
  setAttribute(icon, "aria-hidden", "true");
  return icon;
}

function formatProgressValue(value: number, max: number): string {
  if (max === 100) return `${Math.round((value / max) * 100)}%`;
  const fmt = (n: number) => (Number.isInteger(n) ? String(n) : String(Number(n.toFixed(1))));
  return `${fmt(value)} / ${fmt(max)}`;
}

export function resolveAnswerComponents(root: HtmlParent): void {
  // Bottom-up: replace the outer nodes only after their children are resolved.
  for (const element of descendants(root).reverse()) {
    const component = COMPONENTS[element.tagName];
    if (!component || element.namespaceURI !== HTML_NS) continue;
    const node = createNode(component.tag, component.className);
    if (element.tagName === "icon") {
      const name = getAttribute(element, "name");
      if (!name || !isRichIcon(name)) {
        remove(element);
        continue;
      }
      setAttribute(node, "data-icon", name);
      const size = getAttribute(element, "size");
      if (size && PROPS.size.includes(size)) setAttribute(node, "data-ui-size", size);
      setAttribute(node, "aria-hidden", "true");
    } else if (element.tagName === "item") {
      const firstImage = elementChildren(element).find((child) => child.tagName === "img");
      if (firstImage) append(node, firstImage);
      else {
        const iconName = getAttribute(element, "icon");
        if (iconName && isRichIcon(iconName)) {
          append(node, createIconSpan(iconName));
        }
      }
      const content = createNode("div");
      append(content, ...element.childNodes);
      append(node, content);
    } else if (element.tagName === "badge") {
      const tone = normalizeTone(getAttribute(element, "tone"), SEMANTIC_TONES);
      if (tone) setAttribute(node, "data-ui-tone", tone);
      const size = getAttribute(element, "size");
      if (size === "sm" || size === "md") setAttribute(node, "data-ui-size", size);
      append(node, ...element.childNodes);
    } else if (element.tagName === "text") {
      const tone = normalizeTone(getAttribute(element, "tone"), TEXT_TONES);
      if (tone) setAttribute(node, "data-ui-tone", tone);
      append(node, ...element.childNodes);
    } else if (element.tagName === "callout") {
      const tone = normalizeTone(getAttribute(element, "tone"), SEMANTIC_TONES) ?? "neutral";
      setAttribute(node, "data-ui-tone", tone);
      const title = getAttribute(element, "title")?.trim().slice(0, 120) ?? "";
      const explicitIcon = getAttribute(element, "icon");
      const iconName =
        explicitIcon && isRichIcon(explicitIcon) ? explicitIcon : CALLOUT_ICONS[tone];
      if (title) {
        const header = createNode("div", "ui-callout-title");
        if (iconName) append(header, createIconSpan(iconName));
        append(header, createNode("strong", undefined, title));
        append(node, header);
      }
      if (element.childNodes.length) {
        const body = createNode("div", "ui-callout-body");
        append(body, ...element.childNodes);
        append(node, body);
      }
    } else if (element.tagName === "stat") {
      const tone = normalizeTone(getAttribute(element, "tone"), TEXT_TONES);
      if (tone) setAttribute(node, "data-ui-tone", tone);
      const value = getAttribute(element, "value")?.trim().slice(0, 80) ?? "";
      const label = getAttribute(element, "label")?.trim().slice(0, 120) ?? "";
      const detail = getAttribute(element, "detail")?.trim().slice(0, 120) ?? "";
      if (value || label || detail) {
        if (value) append(node, createNode("strong", "ui-stat-value", value));
        if (label) append(node, createNode("span", "ui-stat-label", label));
        if (detail) append(node, createNode("small", "ui-stat-detail", detail));
        if (element.childNodes.length) append(node, ...element.childNodes);
      } else {
        append(node, ...element.childNodes);
      }
    } else if (element.tagName === "progress") {
      const rawValue = getAttribute(element, "value");
      const parsedValue = rawValue?.trim() ? Number(rawValue) : Number.NaN;
      if (!Number.isFinite(parsedValue)) {
        remove(element);
        continue;
      }
      const rawMax = getAttribute(element, "max");
      const parsedMax = rawMax?.trim() ? Number(rawMax) : 100;
      const max = Number.isFinite(parsedMax) && parsedMax > 0 ? parsedMax : 100;
      const clamped = Math.min(max, Math.max(0, parsedValue));
      const tone = normalizeTone(getAttribute(element, "tone"), TEXT_TONES);
      if (tone) setAttribute(node, "data-ui-tone", tone);
      const label = getAttribute(element, "label")?.trim().slice(0, 120) ?? "";
      setAttribute(node, "role", "progressbar");
      setAttribute(node, "aria-valuenow", String(clamped));
      setAttribute(node, "aria-valuemin", "0");
      setAttribute(node, "aria-valuemax", String(max));
      setAttribute(node, "aria-label", label || "Progress");
      const header = createNode("div", "ui-progress-header");
      if (label) append(header, createNode("span", "ui-progress-label", label));
      append(header, createNode("span", "ui-progress-value", formatProgressValue(clamped, max)));
      const track = createNode("div", "ui-progress-track");
      append(track, createNode("span", "ui-progress-fill"));
      append(node, header, track);
    } else {
      if (element.tagName === "squire-image") {
        const src = getAttribute(element, "src");
        if (src) setAttribute(node, "src", src);
        setAttribute(node, "alt", getAttribute(element, "alt") || "Image unavailable");
      }
      for (const prop of component.props) {
        const value = getAttribute(element, prop);
        if (value !== null && PROPS[prop].includes(value))
          setAttribute(node, `data-ui-${prop}`, value);
      }
      append(node, ...element.childNodes);
    }
    replaceWith(element, node);
  }
}
