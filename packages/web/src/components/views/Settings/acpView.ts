import type { AcpAuthMethod, AcpStatusView } from "@/platform/desktopClient";

/** What the page tells the user, in their terms, for each connection state. */
interface Headline {
  title: string;
  text: string;
}

export function headline(view: AcpStatusView): Headline {
  const probe = view.probe;
  switch (view.status) {
    case "ready": {
      const version = probe?.adapter?.version;
      const which = version ? `Antigravity ${version}` : "Antigravity";
      return {
        title: "Ready to use",
        text: `Using ${which} on this computer. Choose an Antigravity model when you start a chat.`,
      };
    }
    case "auth_required": {
      return {
        title: "Sign in to Antigravity",
        text: "Antigravity is installed. Sign in once and Squire will use that account.",
      };
    }
    case "missing": {
      return {
        title: "Antigravity isn't installed",
        text: "Install the Antigravity CLI to chat with Antigravity models in Squire.",
      };
    }
    case "installing": {
      return {
        title: "Installing Antigravity…",
        text: "This usually takes under a minute.",
      };
    }
    case "incompatible": {
      return {
        title: "Squire can't use this Antigravity",
        text: probe?.detail ?? "",
      };
    }
    case "error": {
      return {
        title: "Squire couldn't start Antigravity",
        text: probe?.error ?? "",
      };
    }
    case "checking": {
      return {
        title: "Checking for Antigravity…",
        text: "Looking for the Antigravity CLI on this computer.",
      };
    }
  }
}

/** Antigravity is busy on its own, so `view`'s buttons wait. */
export function isWorking(view: AcpStatusView) {
  return view.status === "checking" || view.status === "installing";
}

export function isApiKeyMethod(method: AcpAuthMethod) {
  const id = method.id.toLowerCase();
  return id.includes("api-key") || id.includes("api_key");
}

/** Sign-ins Squire can start itself; terminal ones are described instead. */
export function signInMethods(view: AcpStatusView) {
  return (view.probe?.adapter?.authMethods ?? []).filter((m) => !m.terminal);
}

/** The sign-in offered first: the first account sign-in, else the first method. */
export function primarySignIn(view: AcpStatusView) {
  const methods = signInMethods(view);
  return methods.find((m) => !isApiKeyMethod(m)) ?? methods[0] ?? null;
}

export function canSignOut(view: AcpStatusView) {
  const probe = view.probe;
  return Boolean(probe?.adapter?.capabilities.logout && probe.authState === "authenticated");
}

/** Installing helps when Antigravity is missing, or when the one Squire found is too old. */
export function installLabel(view: AcpStatusView) {
  if (!view.canInstall) return null;
  if (view.status === "missing") return "Install Antigravity";
  if (view.status === "incompatible" && view.probe?.runtime?.kind === "detected") {
    return "Update Antigravity";
  }
  return null;
}
