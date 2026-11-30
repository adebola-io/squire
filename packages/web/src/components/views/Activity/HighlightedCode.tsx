import { highlightCodeTokens, type CodeLineTokens } from "@squire/markdown/highlight";
import { Cell, For, If } from "retend";

import { CodeLine } from "@/components/ui/CodeTokens";

interface HighlightedCodeProps {
  source: string;
}

/** Prepared-token cache lifetime. */
const PREPARED_MS = 10_000;
const prepared = new Map<string, CodeLineTokens[]>();

/** Cache highlighted tokens briefly so a prepared view can render synchronously. */
export async function prepareHighlightedCode(sources: Iterable<string>): Promise<void> {
  await Promise.all(
    [...new Set(sources)].map(async (source) => {
      if (prepared.has(source)) return;
      const tokens = await highlightCodeTokens(source);
      prepared.set(source, tokens);
      setTimeout(() => {
        if (prepared.get(source) === tokens) prepared.delete(source);
      }, PREPARED_MS);
    }),
  );
}

/** Render syntax-highlighted code, each line after the newline that separated it. */
export function HighlightedCode(props: HighlightedCodeProps) {
  const { source } = props;
  const lines = prepared.get(source) ?? Cell.derivedAsync(async () => highlightCodeTokens(source));
  return (
    <pre tabIndex={0} aria-label="Tool code">
      {For(lines, (spans, index) => (
        <>
          {If(index, () => "\n")}
          <CodeLine spans={spans} />
        </>
      ))}
    </pre>
  );
}
