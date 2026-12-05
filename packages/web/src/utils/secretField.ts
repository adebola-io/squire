import { Cell } from "retend";
import type { IconName } from "squire-ui";

/**
 * Whether the engine can mask a text input with CSS. Browsers and password managers treat every
 * `type="password"` input as a login field: they ignore `autocomplete="off"` on it, fill saved
 * passwords into it and offer to save what was typed. Masking a text input instead keeps secret
 * fields out of that machinery. Engines without `-webkit-text-security` fall back to a password
 * input.
 */
const canMaskText = typeof CSS !== "undefined" && CSS.supports("-webkit-text-security", "disc");

/**
 * Attributes that stop browsers and password managers (1Password, LastPass, Bitwarden, Dashlane)
 * from filling a secret field or offering to save it.
 */
const noAutofill = {
  autocomplete: "off",
  autocorrect: "off",
  autocapitalize: "off",
  spellcheck: "false",
  "data-1p-ignore": "true",
  "data-lpignore": "true",
  "data-bwignore": "true",
  "data-form-type": "other",
} as const;

/** Spread onto an always-hidden secret input. */
export function secretInputAttributes() {
  return {
    ...noAutofill,
    type: canMaskText ? ("text" as const) : ("password" as const),
    "data-secret-masked": "true",
  };
}

/**
 * Secret-field visibility state and toggle labels. `noun` supplies the field name used in the
 * label. Spread `attributes` onto the input.
 */
export function useSecretVisibility(noun = "API key") {
  const visible = Cell.source(false);
  const inputType = Cell.derived(() => (canMaskText || visible.get() ? "text" : "password"));
  const masked = Cell.derived(() => !visible.get());
  const label = Cell.derived(() => `${visible.get() ? "Hide" : "Show"} ${noun}`);
  const icon = Cell.derived((): IconName => (visible.get() ? "eyeClosed" : "eye"));
  const toggle = () => visible.set(!visible.get());
  const hide = () => visible.set(false);
  const attributes = { ...noAutofill, type: inputType, "data-secret-masked": masked };
  return { attributes, label, icon, toggle, hide };
}
