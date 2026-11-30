import { getAttribute, type HtmlElement, descendants } from "@squire/markdown/htmlTree";
import { Cell, If, type SourceCell } from "retend";
import type { JSX } from "retend/jsx-runtime";

export interface TabGroupState {
  activeTab: SourceCell<string | null>;
  panels: ReadonlySet<string>;
}

export type RichFormField =
  | {
      kind: "text";
      name: string;
      value: string;
      initialValue: string;
    }
  | {
      kind: "checkbox" | "radio";
      name: string;
      value: string;
      checked: boolean;
      initialChecked: boolean;
    };

export interface RichFormState {
  register: (field: RichFormField) => void;
  selectRadio: (field: RichFormField) => void;
}

export type AttrMap = Record<string, unknown>;

interface MarkdownRichTabsProps {
  element: HtmlElement;
  attrs: AttrMap;
  renderChildren: (tabs: TabGroupState) => JSX.Template;
}

/** Sanitized `.ui-tabs`. The sanitizer already marked the initial tab `aria-selected="true"`. */
export function MarkdownRichTabs(props: MarkdownRichTabsProps) {
  const { element, attrs, renderChildren } = props;
  const panels = new Set<string>();
  let initialTab: string | null = null;
  for (const node of descendants(element)) {
    const panel = getAttribute(node, "data-panel");
    if (panel !== null) panels.add(panel);
    if (initialTab === null && getAttribute(node, "aria-selected") === "true") {
      initialTab = getAttribute(node, "data-tab");
    }
  }
  const activeTab = Cell.source(initialTab);
  return <div {...attrs}>{renderChildren({ activeTab, panels })}</div>;
}

interface MarkdownRichFormProps {
  attrs: AttrMap;
  renderChildren: (form: RichFormState) => JSX.Template;
}

/** A reply form: submitting shows the entered values in place and never leaves the app. */
export function MarkdownRichForm(props: MarkdownRichFormProps) {
  const { attrs, renderChildren } = props;
  const result = Cell.source<string | null>(null);
  const fields: RichFormField[] = [];
  const form: RichFormState = {
    register(field) {
      fields.push(field);
    },
    selectRadio(selected) {
      for (const field of fields) {
        if (field.kind === "radio" && field.name === selected.name) {
          field.checked = field === selected;
        }
      }
    },
  };

  const onSubmit = () => {
    const values: string[] = [];
    for (const field of fields) {
      if (field.kind !== "text" && !field.checked) continue;
      values.push(`${field.name}: ${field.value.slice(0, 200)}`);
    }
    result.set(values.join("\n") || "No values selected");
  };

  const onReset = () => {
    for (const field of fields) {
      if (field.kind === "text") {
        field.value = field.initialValue;
      } else {
        field.checked = field.initialChecked;
      }
    }
  };

  return (
    <form {...attrs} onSubmit--prevent={onSubmit} onReset={onReset}>
      {renderChildren(form)}
      {If(result, (text) => (
        <output class="ui-form-result">{text}</output>
      ))}
    </form>
  );
}
