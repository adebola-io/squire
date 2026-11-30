import { Icon, type IconName } from "squire-ui";

import classes from "./DeviceIcon.module.css";

/** Device kinds the account and the switcher map to icons. */
const ICONS: Record<string, IconName> = {
  laptop: "laptop",
  desktop: "computer",
  server: "server",
  tablet: "tablet",
  phone: "phone",
};

interface DeviceIconProps {
  /** Optional until the server reports kinds. */
  kind?: string | null;
}

/** One icon per kind of device, wherever devices are listed. */
export function DeviceIcon(props: DeviceIconProps) {
  const { kind } = props;
  const known = kind === null || kind === undefined ? undefined : ICONS[kind];

  return <Icon name={known ?? "computer"} aria-hidden="true" class={classes.icon} />;
}
