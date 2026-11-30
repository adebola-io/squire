import { Cell } from "retend";

import { useColorScheme } from "@/scopes/ColorSchemeScope";

import type { BrandTarget } from "./brandLinks";

import classes from "./Chat.module.css";

/** A service's mark, taken from the plugin's own artwork and swapped for the theme's variant. */
export function BrandMark(props: BrandTarget) {
  const { id, dark } = props;
  const colorScheme = useColorScheme();
  const src = Cell.derived(() => {
    const variant = dark && colorScheme.get() === "dark" ? "-dark" : "";
    return `/brand/${id}${variant}.svg`;
  });

  return <img src={src} alt="" aria-hidden="true" data-brand={id} class={classes.brandMark} />;
}
