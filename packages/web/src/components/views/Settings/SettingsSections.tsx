/** Shared definitions for Settings navigation, routes and titles. */
export const SETTINGS_SECTIONS = [
  { path: "/settings", name: "General", icon: "settings", exact: true },
  { path: "/settings/personalization", name: "Personalization", icon: "message", exact: false },
  {
    path: "/settings/account",
    name: "Account",
    icon: "user",
    exact: false,
  },
  {
    path: "/settings/providers",
    name: "Providers",
    icon: "extension",
    exact: false,
  },
  {
    path: "/settings/workspaces",
    name: "Workspaces",
    icon: "grid",
    exact: false,
  },
  {
    path: "/settings/routines",
    name: "Routines",
    icon: "routine",
    exact: false,
  },
  {
    path: "/settings/devices",
    name: "Devices",
    icon: "computer",
    exact: false,
  },
  {
    path: "/settings/privacy",
    name: "Security & data",
    icon: "padlock",
    exact: false,
  },
  {
    path: "/settings/advanced",
    name: "Advanced",
    icon: "sliders",
    exact: false,
  },
] as const;
