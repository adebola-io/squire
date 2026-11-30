import type {} from "retend-web/jsx-runtime";
import type { JSX } from "retend/jsx-runtime";

export type SVGProps = JSX.IntrinsicElements["svg"];

/**
 * Default 32-unit icon frame. Icons drawn on a different grid set their own `viewBox`; a 1.2
 * stroke on the 24-unit grid matches the default 1.6 stroke at the same rendered size. Every icon
 * carries the `squire-icon` class so a brand colour can outrank the tint a container gives its
 * icons.
 */
export function Svg({ children, class: className, viewBox = "0 0 32 32", ...props }: SVGProps) {
  return (
    <svg
      width="32"
      height="32"
      viewBox={viewBox}
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      class={["squire-icon", className]}
      {...props}
    >
      {children}
    </svg>
  );
}
