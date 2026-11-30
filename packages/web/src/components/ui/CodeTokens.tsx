import type { CodeLineTokens, CodeSpan } from "@squire/markdown/highlight";
import type { JSX } from "retend/jsx-runtime";

interface CodeLineProps {
  spans: CodeLineTokens;
}

function renderSpan(span: CodeSpan): JSX.Template {
  const content = span.changed ? <span data-change="">{span.text}</span> : span.text;
  return span.syntax ? <span data-syntax={span.syntax}>{content}</span> : content;
}

/** One syntax-highlighted line. */
export function CodeLine(props: CodeLineProps) {
  return props.spans.map(renderSpan);
}
