import {
  attributeName,
  descendants,
  elementChildren,
  getAttribute,
  hasAttribute,
  hasClass,
  isElement,
  isText,
  textContent,
  type HtmlElement,
  type HtmlFragment,
  type HtmlNode,
} from "@squire/markdown/htmlTree";
import { Cell, jsx } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { FadeScroll } from "squire-ui";

import { useImageZoom, ZoomImage, zoomImageId } from "@/components/ui/ImageZoom/ImageZoom";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";

import { brandForHref } from "./brandLinks";
import { BrandMark } from "./BrandMark";
import { MarkdownCodeBlock } from "./MarkdownCode";
import { LocalFileLink, RemoteFilePath } from "./MarkdownLinks";
import { CODE_BLOCK_ATTRIBUTE, LOCAL_PATH_ATTRIBUTE } from "./markdownRender";
import {
  MarkdownRichForm,
  MarkdownRichTabs,
  type AttrMap,
  type RichFormField,
  type RichFormState,
  type TabGroupState,
} from "./MarkdownRich";

import classes from "./Chat.module.css";

/** HTML boolean attributes that parse5 stores as `""` when present. */
const BOOLEAN_ATTRS = new Set([
  "checked",
  "disabled",
  "hidden",
  "multiple",
  "open",
  "readonly",
  "required",
  "selected",
]);

const IGNORED_INPUT_TYPES = new Set(["password", "submit", "reset", "button"]);

type FormValueElement = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;

export interface MarkdownRenderContext {
  interactive: boolean;
  device: DeviceId;
  remoteTitle: Cell<string>;
  insideLink: boolean;
  tabs: TabGroupState | null;
  form: RichFormState | null;
}

function initialSelectValue(select: HtmlElement): string {
  const options = descendants(select).filter((node) => node.tagName === "option");
  const chosen = options.find((option) => hasAttribute(option, "selected")) ?? options[0];
  if (!chosen) return "";
  return getAttribute(chosen, "value") ?? textContent(chosen);
}

function bindRichFormField(
  tag: "input" | "textarea" | "select",
  node: HtmlElement,
  props: AttrMap,
  form: RichFormState,
): void {
  const name = getAttribute(node, "name");
  if (!name) return;
  if (tag === "input") {
    const type = (getAttribute(node, "type") ?? "text").toLowerCase();
    if (IGNORED_INPUT_TYPES.has(type)) return;
    if (type === "checkbox" || type === "radio") {
      const initialChecked = hasAttribute(node, "checked");
      const entry: RichFormField = {
        kind: type,
        name,
        value: getAttribute(node, "value") ?? "on",
        checked: initialChecked,
        initialChecked,
      };
      form.register(entry);
      props.onChange = (event: Event) => {
        const target = event.currentTarget as HTMLInputElement;
        if (type === "radio") {
          if (target.checked) form.selectRadio(entry);
        } else {
          entry.checked = target.checked;
        }
      };
      return;
    }
  }
  const initialValue =
    tag === "textarea"
      ? textContent(node)
      : tag === "select"
        ? initialSelectValue(node)
        : (getAttribute(node, "value") ?? "");
  const entry: RichFormField = { kind: "text", name, value: initialValue, initialValue };
  form.register(entry);
  const syncValue = (event: Event) => {
    entry.value = (event.currentTarget as FormValueElement).value;
  };
  if (tag === "select") {
    props.onChange = syncValue;
  } else {
    props.onInput = syncValue;
  }
}

interface MarkdownZoomImageProps {
  src: string;
  alt: string;
}

/** Reply image that opens in the shared zoom viewer. */
function MarkdownZoomImage(props: MarkdownZoomImageProps) {
  const { src, alt } = props;
  const openZoom = useImageZoom();
  const id = zoomImageId();
  return (
    <span id={id} data-zoom="" onClick={() => openZoom({ id, src, alt })}>
      <ZoomImage id={id} src={src} alt={alt} />
    </span>
  );
}

/**
 * Attributes as Retend props. The tree is already safe: assistant HTML went through the
 * sanitizer's allowlists and every other source had its HTML escaped by the Markdown renderer.
 */
function elementProps(element: HtmlElement): AttrMap {
  const props: AttrMap = {};
  for (const attr of element.attrs) {
    const name = attributeName(attr);
    props[name] =
      BOOLEAN_ATTRS.has(name) && (attr.value === "" || attr.value === name) ? true : attr.value;
  }
  return props;
}

/** Markdown images, and `<Image>` components that are not a thumbnail beside text. */
function isZoomableImage(element: HtmlElement, parent: HtmlElement | null, insideLink: boolean) {
  if (insideLink || hasAttribute(element, "data-scheme")) return false;
  if (!hasAttribute(element, "class")) return true;
  if (!hasClass(element, "ui-component-image")) return false;
  return parent === null || !(hasClass(parent, "ui-row") || hasClass(parent, "ui-recommendation"));
}

function renderChildNodes(
  nodes: HtmlNode[],
  parent: HtmlElement | null,
  ctx: MarkdownRenderContext,
): JSX.Template[] {
  return nodes.map((child) => renderHtmlNode(child, parent, ctx));
}

function renderHtmlNode(
  node: HtmlNode,
  parent: HtmlElement | null,
  ctx: MarkdownRenderContext,
): JSX.Template {
  if (isText(node)) return node.value;
  if (!isElement(node)) return null;
  const tag = node.tagName;

  // The Markdown renderer emits `<div data-code-block data-code-language><pre>…</pre></div>`.
  // Reply HTML may carry the same attribute, so only that exact shape becomes a code block.
  const pre = tag === "div" && hasAttribute(node, CODE_BLOCK_ATTRIBUTE) && elementChildren(node)[0];
  if (pre && pre.tagName === "pre") {
    return (
      <MarkdownCodeBlock
        language={getAttribute(node, "data-code-language") ?? ""}
        codeText={textContent(pre)}
        pre={renderHtmlNode(pre, node, ctx)}
      />
    );
  }

  if (tag === "a" && hasAttribute(node, LOCAL_PATH_ATTRIBUTE)) {
    const path = getAttribute(node, LOCAL_PATH_ATTRIBUTE)!;
    const children = renderChildNodes(node.childNodes, node, { ...ctx, insideLink: true });
    if (ctx.device !== LOCAL_DEVICE) {
      return (
        <RemoteFilePath path={path} title={ctx.remoteTitle}>
          {children}
        </RemoteFilePath>
      );
    }
    return (
      <LocalFileLink
        path={path}
        href={getAttribute(node, "href") ?? undefined}
        initialTitle={getAttribute(node, "title") ?? undefined}
        class={getAttribute(node, "class") ?? undefined}
      >
        {children}
      </LocalFileLink>
    );
  }

  // Only assistant replies (interactive) can contain sanitized HTML.
  if (ctx.interactive) {
    if (hasClass(node, "ui-gallery")) {
      return (
        <FadeScroll
          direction="horizontal"
          role="region"
          aria-label="Image gallery"
          tabIndex={0}
          class={classes.galleryScroll}
        >
          <div data-fade-scroll-rendered="" class="ui-gallery">
            {renderChildNodes(node.childNodes, node, ctx)}
          </div>
        </FadeScroll>
      );
    }
    if (tag === "img" && isZoomableImage(node, parent, ctx.insideLink)) {
      return (
        <MarkdownZoomImage
          src={getAttribute(node, "src") ?? ""}
          alt={getAttribute(node, "alt") ?? ""}
        />
      );
    }
    if (hasClass(node, "ui-tabs")) {
      return (
        <MarkdownRichTabs
          element={node}
          attrs={elementProps(node)}
          renderChildren={(tabs) => renderChildNodes(node.childNodes, node, { ...ctx, tabs })}
        />
      );
    }
    // Every reply form is a local preview, `ui-form` or not: none may submit and navigate the app.
    if (tag === "form") {
      return (
        <MarkdownRichForm
          attrs={elementProps(node)}
          renderChildren={(form) => renderChildNodes(node.childNodes, node, { ...ctx, form })}
        />
      );
    }
  }

  const props = elementProps(node);

  // Tab buttons and panels inside `.ui-tabs` bind to the group's active tab.
  if (ctx.tabs !== null) {
    const { activeTab, panels } = ctx.tabs;
    const tabValue = tag === "button" ? getAttribute(node, "data-tab") : null;
    if (tabValue !== null) {
      props["aria-selected"] = Cell.derived(() => String(activeTab.get() === tabValue));
      props.onClick = () => {
        if (panels.has(tabValue)) activeTab.set(tabValue);
      };
    }
    const panelValue = getAttribute(node, "data-panel");
    if (panelValue !== null) {
      props.hidden = Cell.derived(() => activeTab.get() !== panelValue);
    }
  }

  if (ctx.form !== null && (tag === "input" || tag === "textarea" || tag === "select")) {
    bindRichFormField(tag, node, props, ctx.form);
  }

  const childCtx = tag === "a" ? { ...ctx, insideLink: true } : ctx;
  const children = renderChildNodes(node.childNodes, node, childCtx);
  const brand = tag === "a" ? brandForHref(getAttribute(node, "href") ?? "") : null;
  props.children = brand ? [<BrandMark id={brand.id} dark={brand.dark} />, ...children] : children;
  return jsx(tag, props);
}

/** Render a sanitized Markdown tree as Retend nodes. */
export function renderHtmlFragment(
  fragment: HtmlFragment,
  ctx: MarkdownRenderContext,
): JSX.Template {
  return renderChildNodes(fragment.childNodes, null, ctx);
}
