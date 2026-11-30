import { Menu } from "innate-ui";
import { Cell, If, Switch } from "retend";
import { useRouter } from "retend/router";
import { Icon, Skeleton } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { MobileSheet, SheetAction } from "@/components/ui/MobileSheet/MobileSheet";
import {
  OptionsMenuContent,
  OptionsMenuItem,
  OptionsMenuSeparator,
  OptionsMenuText,
} from "@/components/ui/OptionsMenu";
import { useAccountView } from "@/scopes/AccountScope";
import { useLayout } from "@/scopes/LayoutScope";
import { useUpdate } from "@/scopes/UpdateScope";

import { AccountAvatar } from "./AccountAvatar";

import classes from "./Sidebar.module.css";

type UpdateIconKind = "busy" | "available" | "check";

function useUpdateMenuPresentation() {
  const {
    status,
    error,
    checking,
    updating,
    updateAvailable,
    canUpdate,
    restartRequired,
    check,
    apply,
  } = useUpdate();

  const manualOnly = Cell.derived(
    () => updateAvailable.get() && !canUpdate.get() && !restartRequired.get(),
  );
  const busy = Cell.derived(() => checking.get() || updating.get());
  const disabled = Cell.derived(() => busy.get() || manualOnly.get());
  const showDot = Cell.derived(
    () => (restartRequired.get() || (updateAvailable.get() && canUpdate.get())) && !updating.get(),
  );
  const iconKind = Cell.derived((): UpdateIconKind => {
    if (busy.get()) return "busy";
    if (restartRequired.get() || (updateAvailable.get() && canUpdate.get())) return "available";
    return "check";
  });

  const actionTitle = Cell.derived(() => {
    const current = status.get();
    if (current?.state === "restarting") return "Restarting Squire…";
    if (current?.state === "restart_required") return "Restart to finish";
    if (current?.state === "installing") return "Installing update…";
    if (current?.state === "downloading") {
      return current.percent !== null ? `Downloading… ${current.percent}%` : "Downloading update…";
    }
    if (checking.get()) return "Checking for updates…";
    if (current?.updateAvailable && current.latestVersion !== null) {
      return current.canUpdate
        ? `Update to v${current.latestVersion}`
        : `v${current.latestVersion} available`;
    }
    return "Check for updates";
  });

  const actionDetail = Cell.derived(() => {
    const current = status.get();
    if (current === null) return "";
    if (current.state === "restart_required") {
      return current.latestVersion !== null
        ? `v${current.latestVersion} installed`
        : "Restart Squire";
    }
    if (current.state === "restarting" && current.latestVersion !== null) {
      return `Applying v${current.latestVersion}`;
    }
    if (
      (current.state === "downloading" || current.state === "installing") &&
      current.latestVersion !== null
    ) {
      return `Updating to v${current.latestVersion}`;
    }
    if (current.updateAvailable) {
      return current.canUpdate
        ? `Current v${current.currentVersion}`
        : `Update manually (v${current.currentVersion})`;
    }
    return current.checkedAt !== null
      ? `v${current.currentVersion} · Up to date`
      : `v${current.currentVersion}`;
  });

  const triggerUpdateAction = () => {
    if (disabled.peek()) return;
    if (restartRequired.peek() || updateAvailable.peek()) {
      apply();
    } else {
      check();
    }
  };

  return {
    error,
    disabled,
    showDot,
    iconKind,
    actionTitle,
    actionDetail,
    triggerUpdateAction,
  };
}

interface UpdateMenuIconProps {
  kind: Cell<UpdateIconKind>;
}

function UpdateMenuIcon(props: UpdateMenuIconProps) {
  const { kind } = props;
  return Switch(kind, {
    busy: () => <Icon name="loading" aria-hidden="true" class={classes.avatarLoader} />,
    available: () => <Icon name="upload" aria-hidden="true" class={classes.updateIcon} />,
    check: () => <Icon name="refresh" aria-hidden="true" />,
  });
}

/** On phones the profile menu is a bottom sheet. */
function MobileAccountMenu() {
  const view = useAccountView();
  const update = useUpdateMenuPresentation();
  const router = useRouter();
  const open = Cell.source(false);
  const name = Cell.derivedAsync(async (get) => {
    const current = await get(view);
    return current.state === "signedIn" ? current.name : "Not signed in";
  });
  const label = Cell.derived(() =>
    view.pending.get() ? "Loading account" : "Account and settings",
  );
  const close = () => open.set(false);
  const go = (href: string) => {
    close();
    void router.navigate(href);
  };
  const onOpen = () => open.set(true);
  const onAccount = () => go("/settings/account");
  const onSettings = () => go("/settings");
  const onUpdate = () => {
    close();
    update.triggerUpdateAction();
  };

  return (
    <div class={classes.accountRow}>
      <button
        type="button"
        aria-label={label}
        aria-busy={view.pending}
        aria-haspopup="dialog"
        aria-expanded={open}
        class={classes.accountTrigger}
        onClick={onOpen}
      >
        <AccountAvatar />
        {If(view.pending, {
          true: () => <Skeleton class={classes.accountNameSkeleton} />,
          false: () => (
            <span title={name} class={classes.accountName}>
              {name}
            </span>
          ),
        })}
        {If(update.showDot, () => (
          <span aria-hidden="true" class={classes.updateDot} />
        ))}
        <Icon name="caret" aria-hidden="true" class={classes.accountCaret} />
      </button>
      <MobileSheet
        id="account-sheet"
        label="Account and settings"
        open={open}
        onOpenChange={(next) => open.set(next)}
      >
        <SheetAction start={<Icon name="user" aria-hidden="true" />} onClick={onAccount}>
          Account
        </SheetAction>
        <SheetAction start={<Icon name="settings" aria-hidden="true" />} onClick={onSettings}>
          Settings
        </SheetAction>
        <SheetAction
          start={<UpdateMenuIcon kind={update.iconKind} />}
          disabled={update.disabled}
          onClick={onUpdate}
        >
          <span class={classes.mobileUpdateText}>
            <span>{update.actionTitle}</span>
            {If(update.actionDetail, (detail) => (
              <span class={classes.mobileUpdateDetail}>{detail}</span>
            ))}
          </span>
        </SheetAction>
      </MobileSheet>
      <ErrorToast error={update.error} />
    </div>
  );
}

/** The desktop account menu uses Innate's menu and native nested submenu. */
function DesktopAccountMenu() {
  const view = useAccountView();
  const update = useUpdateMenuPresentation();
  const router = useRouter();
  const open = Cell.source(false);
  const name = Cell.derivedAsync(async (get) => {
    const current = await get(view);
    return current.state === "signedIn" ? current.name : "Not signed in";
  });
  const label = Cell.derived(() =>
    view.pending.get() ? "Loading account" : "Account and settings",
  );
  const onAccount = () => {
    void router.navigate("/settings/account");
  };
  const onSettings = () => {
    void router.navigate("/settings");
  };

  return (
    <div class={classes.accountRow}>
      <Menu side="top" align="start" open={open} onOpenChange={(next) => open.set(next)}>
        <Menu.Trigger>
          <button
            type="button"
            aria-label={label}
            aria-busy={view.pending}
            title={label}
            class={classes.accountTrigger}
          >
            <AccountAvatar />
            {If(view.pending, {
              true: () => <Skeleton class={classes.accountNameSkeleton} />,
              false: () => (
                <span title={name} class={classes.accountName}>
                  {name}
                </span>
              ),
            })}
            {If(update.showDot, () => (
              <span aria-hidden="true" class={classes.updateDot} />
            ))}
            <Icon name="caret" aria-hidden="true" class={classes.accountCaret} />
          </button>
        </Menu.Trigger>
        <OptionsMenuContent aria-label="Account and settings" class={classes.nativeAccountMenu}>
          <OptionsMenuItem onClick={onAccount}>
            <Menu.Item.Start>
              <Icon name="user" aria-hidden="true" />
            </Menu.Item.Start>
            Account
          </OptionsMenuItem>
          <OptionsMenuItem onClick={onSettings}>
            <Menu.Item.Start>
              <Icon name="settings" aria-hidden="true" />
            </Menu.Item.Start>
            Settings
          </OptionsMenuItem>
          <OptionsMenuSeparator />
          <OptionsMenuItem disabled={update.disabled} onClick={update.triggerUpdateAction}>
            <Menu.Item.Start>
              <UpdateMenuIcon kind={update.iconKind} />
            </Menu.Item.Start>
            <OptionsMenuText name={update.actionTitle} detail={update.actionDetail} />
          </OptionsMenuItem>
        </OptionsMenuContent>
      </Menu>
      <ErrorToast error={update.error} />
    </div>
  );
}

/** A menu on desktop, a bottom sheet on phones. */
export function AccountMenu() {
  const { isMobile } = useLayout();
  return If(isMobile, { true: MobileAccountMenu, false: DesktopAccountMenu });
}
