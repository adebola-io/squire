import { Cell, If, onSetup } from "retend";
import { Button, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import {
  getChatGPTStatus,
  signOutChatGPT,
  startChatGPTSignIn,
  type ChatGPTStatus,
} from "@/platform/desktopClient";
import { errorMessage } from "@/utils/misc";

import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

interface ChatGPTAction {
  action: () => Promise<unknown>;
  updateModels?: boolean;
}

function useChatGPTConnection() {
  const { device, refreshProviders } = useSettings();
  const status = Cell.source<ChatGPTStatus | null>(null);
  let disposed = false;

  const loadStatus = Cell.task(async () => {
    const next = await getChatGPTStatus(device.get());
    if (!disposed) status.set(next);
  });

  const runAction = Cell.task(async ({ action, updateModels = true }: ChatGPTAction) => {
    await action();
    await loadStatus.runWith(undefined);
    if (updateModels) refreshProviders();
  });

  const busy = runAction.pending;
  const displayedError = Cell.derived(() => {
    const cause = runAction.error.get() ?? loadStatus.error.get();
    return cause !== null ? errorMessage(cause) : (status.get()?.error ?? null);
  });
  const pending = Cell.derived(() => status.get()?.pending ?? false);
  const connected = Cell.derived(() => status.get()?.connected ?? false);
  const verificationUri = Cell.derived(() => status.get()?.verificationUri ?? null);
  const userCode = Cell.derived(() => status.get()?.userCode ?? null);

  const waitForSignIn = async () => {
    for (let i = 0; i < 900 && !disposed; i++) {
      await new Promise<void>((resolve) => setTimeout(resolve, 1000));
      if (disposed) return;
      await loadStatus.runWith(undefined);
      const next = status.peek();
      if (loadStatus.error.peek() === null && next && !next.pending) {
        refreshProviders();
        return;
      }
    }
  };

  const start = () => {
    if (busy.get()) return;
    void runAction.runWith({
      action: async () => {
        await startChatGPTSignIn(device.get());
        void waitForSignIn();
      },
      updateModels: false,
    });
  };

  const signOut = () => {
    if (busy.get()) return;
    void runAction.runWith({ action: () => signOutChatGPT(device.get()) });
  };

  onSetup(() => {
    void loadStatus.runWith(undefined);
    return () => {
      disposed = true;
    };
  });

  return { busy, pending, connected, verificationUri, userCode, displayedError, start, signOut };
}

export function ChatGPTConnection() {
  const { busy, pending, connected, verificationUri, userCode, displayedError, start, signOut } =
    useChatGPTConnection();

  return (
    <section aria-label="ChatGPT account" class={classes.chatgptConnection}>
      <div class={classes.chatgptHeading}>
        <div>
          <h3>ChatGPT account</h3>
          <p>Connect your ChatGPT subscription using a device authorization code.</p>
        </div>
        {If(connected, () => (
          <span class={classes.chatgptConnected}>
            <Icon name="checkmark" aria-hidden="true" /> Connected
          </span>
        ))}
      </div>
      <div class={classes.chatgptActions}>
        {If(pending, {
          true: () => (
            <Button variant="ghost" disabled={busy} onClick={signOut}>
              Cancel sign-in
            </Button>
          ),
          false: () =>
            If(connected, {
              true: () => (
                <Button variant="ghost" disabled={busy} onClick={signOut}>
                  Sign out
                </Button>
              ),
              false: () => (
                <Button disabled={busy} onClick={start}>
                  <Icon name="openai" aria-hidden="true" />
                  Connect ChatGPT
                </Button>
              ),
            }),
        })}
      </div>
      {If(verificationUri, (uri) => (
        <p class={classes.chatgptNote}>
          Open{" "}
          <a href={uri} target="_blank" rel="noopener noreferrer">
            {uri}
          </a>{" "}
          and enter the code{" "}
          {If(userCode, (code) => (
            <strong class={classes.chatgptDeviceCode}>{code}</strong>
          ))}
          .
        </p>
      ))}
      {If(pending, () => (
        <p class={classes.chatgptNote}>Waiting for device authorization.</p>
      ))}
      <ErrorToast error={displayedError} />
    </section>
  );
}
