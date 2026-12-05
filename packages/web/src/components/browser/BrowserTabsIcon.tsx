import type { JSX } from "retend/jsx-runtime";

type SVGProps = JSX.IntrinsicElements["svg"];

/** "Tab rows": the Tabs list toggle. */
export function BrowserTabsIcon(props: SVGProps) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.6"
      stroke-linecap="round"
      stroke-linejoin="round"
      {...props}
    >
      <rect x="3.5" y="3.5" width="3.5" height="3.5" rx="1" />
      <path d="M10.5 5.25h10" />
      <rect x="3.5" y="10.25" width="3.5" height="3.5" rx="1" />
      <path d="M10.5 12h10" />
      <rect x="3.5" y="17" width="3.5" height="3.5" rx="1" />
      <path d="M10.5 18.75h6" />
    </svg>
  );
}
