import { Cell, If } from "retend";
import { Button, Icon } from "squire-ui";

import type { AccountModel } from "@/components/views/Settings/Account/useAccount";
import { useCopyFeedback } from "@/utils/hooks";

import classes from "./Onboarding.module.css";

interface ApprovalWaitingProps {
  account: AccountModel;
}

/** Keep the code visible while the person compares it with the website. */
function ApprovalCode(props: ApprovalWaitingProps) {
  const { account } = props;
  const { copied, copy: write } = useCopyFeedback(1600);
  const copyLabel = Cell.derived(() => (copied.get() ? "Copied" : "Copy code"));
  const copy = async () => {
    const code = await account.userCode.get();
    if (!code) return;
    await write(code);
  };
  return (
    <>
      <p class={classes.codeLabel}>Code shown in Squire</p>
      <div class={classes.codeRow}>
        <strong class={classes.code}>{account.userCode}</strong>
        <button
          type="button"
          title={copyLabel}
          aria-label={copyLabel}
          class={classes.copyCode}
          onClick={() => void copy()}
        >
          {If(copied, {
            true: () => <Icon name="checkmark" aria-hidden="true" />,
            false: () => <Icon name="copy" aria-hidden="true" />,
          })}
        </button>
      </div>
    </>
  );
}

/** Native link opens the website on the same click that starts the persistent progress state. */
export function ApprovalWaiting(props: ApprovalWaitingProps) {
  const { account } = props;
  const opened = Cell.source(false);
  const approvalUrl = Cell.derivedAsync(
    async (get) => (await get(account.status))?.approvalUrl ?? null,
  );
  const handleOpenApproval = (event: MouseEvent) => {
    if (opened.get()) {
      event.preventDefault();
    } else {
      opened.set(true);
    }
  };

  return (
    <>
      <h1>Approve this device</h1>
      {If(opened, {
        true: () => (
          <p role="status" class={classes.approvalProgress}>
            Finish approval in your browser. Squire will continue automatically once connected.
          </p>
        ),
        false: () => (
          <>
            <p role="status" class={classes.waiting}>
              <span aria-hidden="true" class={classes.waitingDot} />
              Waiting for approval
            </p>
            <p>
              Sign in in your browser, check that the code matches, then approve this device there.
            </p>
          </>
        ),
      })}
      <ApprovalCode account={account} />
      <div class={classes.approvalActions}>
        {If(approvalUrl, (href) => (
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            aria-busy={opened}
            aria-disabled={opened}
            class={classes.openApproval}
            onClick={handleOpenApproval}
          >
            {If(opened, {
              true: () => (
                <>
                  <Icon name="loading" aria-hidden="true" class={classes.approvalSpinner} />
                  Connecting your device
                </>
              ),
              false: () => "Open the approval page",
            })}
          </a>
        ))}
        <Button variant="ghost" onClick={account.disconnect}>
          Cancel
        </Button>
      </div>
      <p class={classes.fine}>
        Only approve a request you started. If the code doesn’t match the one in your browser,
        cancel here and change your Squire password.
      </p>
      {If(opened, () =>
        If(approvalUrl, (href) => (
          <p class={classes.fine}>
            Didn’t open?{" "}
            <a href={href} target="_blank" rel="noopener noreferrer">
              Open the approval page again
            </a>
            .
          </p>
        )),
      )}
    </>
  );
}
