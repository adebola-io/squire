import type { AcpAuthMethod, AcpStatusView } from "@/platform/desktopClient";

/** What the page tells the user, in their terms, for each connection state. */
interface Headline {
  title: string;
  text: string;
}

/** Whether this panel is about Claude Code rather than Antigravity. */
export function isClaude(view: AcpStatusView) {
  return view.driver === "claude_agent";
}

/** The product name, as the user knows it. */
export function productName(view: AcpStatusView) {
  return isClaude(view) ? "Claude Code" : "Antigravity";
}

/** What Squire runs, named in a sentence. */
function runtimeName(view: AcpStatusView) {
  return isClaude(view) ? "the Claude Code adapter" : "Antigravity";
}

export function headline(view: AcpStatusView): Headline {
  const probe = view.probe;
  const product = productName(view);
  switch (view.status) {
    case "ready": {
      const version = probe?.adapter?.version;
      const using = version ? `${runtimeName(view)} ${version}` : runtimeName(view);
      return {
        title: "Ready to use",
        text: isClaude(view)
          ? `Using ${using} on this computer, paid for by your own Claude plan. Choose a Claude model when you start a chat.`
          : `Using ${using} on this computer. Choose an Antigravity model when you start a chat.`,
      };
    }
    case "auth_required": {
      return {
        title: `Sign in to ${isClaude(view) ? "Claude" : product}`,
        text: isClaude(view)
          ? "Claude Code is installed. Sign in once in a terminal and Squire will use that account."
          : "Antigravity is installed. Sign in once and Squire will use that account.",
      };
    }
    case "missing": {
      return {
        title: isClaude(view)
          ? "The Claude Code adapter isn't installed"
          : "Antigravity isn't installed",
        // The server's detail names both install styles for the adapter.
        text: isClaude(view)
          ? (probe?.detail ?? "")
          : "Install the Antigravity CLI to chat with Antigravity models in Squire.",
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
        title: `Squire can't use this ${isClaude(view) ? "Claude Code adapter" : "Antigravity"}`,
        text: probe?.detail ?? "",
      };
    }
    case "error": {
      return {
        title: `Squire couldn't start ${product}`,
        text: probe?.error ?? "",
      };
    }
    case "checking": {
      return {
        title: `Checking for ${product}…`,
        text: isClaude(view)
          ? "Looking for the adapter your Claude Code install provides."
          : "Looking for the Antigravity CLI on this computer.",
      };
    }
  }
}

/** The provider is busy on its own, so `view`'s buttons wait. */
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
  // Claude Code's login is shared with the user's own terminal, so signing out
  // from Squire would sign them out there too (plan 048, D11).
  if (isClaude(view)) return false;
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

/** One command the user runs in their own terminal, and what it does. */
export interface SignInCommand {
  name: string;
  command: string;
  note: string;
}

/** What each sign-in method is, in the user's terms. */
const SIGN_IN_METHODS = {
  claudeai: {
    name: "Claude subscription",
    note: "Uses your own Pro, Max, Team or Enterprise plan.",
  },
  console: {
    name: "Anthropic Console",
    note: "Bills your own Anthropic API account. Squire shows no price either way.",
  },
} as const;

/** Claude Code signs in through its CLI, so the panel hands over the commands the server quoted for that computer's shell. */
export function terminalSignIns(view: AcpStatusView): SignInCommand[] {
  if (!isClaude(view)) return [];
  return view.signInCommands.map(({ method, command }) => ({
    ...SIGN_IN_METHODS[method],
    command,
  }));
}

/** Labels and help for the Advanced fields, which differ per agent. */
export function advancedCopy(view: AcpStatusView) {
  if (isClaude(view)) {
    return {
      commandLabel: "Claude Code adapter command",
      commandHint:
        "Leave empty to use the claude-agent-acp Squire finds. To use another one, enter its full path, such as",
      commandExample: "/usr/local/bin/claude-agent-acp",
      commandWarning:
        "A wrapper or another claude binary can put this chat's MCP token on a command line, where other people using this computer can read it.",
    };
  }
  return {
    commandLabel: "Antigravity command",
    commandHint:
      "Leave empty to use the agy Squire finds. To use another one, enter its full command, such as",
    commandExample: "/opt/agy/bin/agy acp",
    commandWarning: "",
  };
}
