import { If } from "retend";
import type { JSX } from "retend/jsx-runtime";

import { CopyButton } from "./CopyButton";

import classes from "./Chat.module.css";

interface MarkdownCodeBlockProps {
  language: string;
  codeText: string;
  pre: JSX.Template;
}

/** A highlighted code block under a header with its language and a copy button. */
export function MarkdownCodeBlock(props: MarkdownCodeBlockProps) {
  const { language, codeText, pre } = props;
  return (
    <div data-code-block="">
      <div data-code-header="">
        {If(language, () => (
          <span data-code-language="">{language}</span>
        ))}
        <CopyButton label="Copy code" class={classes.codeCopy} text={() => codeText} />
      </div>
      {pre}
    </div>
  );
}
