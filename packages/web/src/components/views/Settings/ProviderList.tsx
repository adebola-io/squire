import { type AsyncCell, Cell, For, If } from "retend";
import { Button, Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import type { DesktopProviderProfile } from "@/platform/desktopClient";

import { AddProvider } from "./AddProvider";
import { ProviderMark } from "./ProviderMark";
import { providerPath } from "./settingsDevice";
import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

/** A custom provider or a configured built-in provider. */
export function isConnected(profile: DesktopProviderProfile) {
  return !profile.builtin || profile.configured;
}

interface ProviderRowProps {
  profile: DesktopProviderProfile;
  /** The provider's page on the chosen computer. */
  href: string;
}

function ProviderRow(props: ProviderRowProps) {
  const { profile, href } = props;
  return (
    <li>
      <AppLink href={href} class={classes.providerRow}>
        <ProviderMark icon={profile.icon} name={profile.displayName} />
        <span title={profile.displayName} class={classes.cardName}>
          {profile.displayName}
        </span>
        <Icon name="caret" aria-hidden="true" class={classes.rowCaret} />
      </AppLink>
    </li>
  );
}

interface ProviderGroupProps {
  id: string;
  heading: string;
  hint: string;
  profiles: AsyncCell<DesktopProviderProfile[]>;
}

function ProviderGroup(props: ProviderGroupProps) {
  const { id, heading, hint, profiles } = props;
  const { device } = useSettings();
  const hasAny = Cell.derivedAsync(async (get) => {
    return (await get(profiles)).length > 0;
  });
  // Each row's link names the chosen computer, so it is built with the list, and the key names
  // the computer too: a row drawn for one computer is never reused, link and all, for another.
  const rows = Cell.derivedAsync(async (get) => {
    const target = get(device);
    return (await get(profiles)).map((profile) => ({
      key: `${target}/${profile.id}`,
      profile,
      href: providerPath(profile.id, target),
    }));
  });
  return If(hasAny, () => {
    return (
      <section aria-labelledby={id} class={classes.providerGroup}>
        <header class={classes.sectionHeader}>
          <h2 id={id}>{heading}</h2>
          <p>{hint}</p>
        </header>
        <ul class={classes.providerList}>
          {For(
            rows,
            ({ profile, href }) => {
              return <ProviderRow profile={profile} href={href} />;
            },
            { key: "key" },
          )}
        </ul>
      </section>
    );
  });
}

/** Group configured providers before providers that still need credentials. */
export function ProviderList() {
  const { providers, refreshProviders, failure } = useSettings();
  const profiles = Cell.derivedAsync(async (get) => {
    return (await get(providers)).profiles;
  });
  const connected = Cell.derivedAsync(async (get) => {
    return (await get(profiles)).filter(isConnected);
  });
  const available = Cell.derivedAsync(async (get) => {
    return (await get(profiles)).filter((profile) => {
      return !isConnected(profile);
    });
  });
  const noneConnected = Cell.derivedAsync(async (get) => {
    return !get(providers.pending) && (await get(connected)).length === 0;
  });
  const providersError = Cell.derived(() => {
    const cause = providers.error.get();
    return cause === null ? null : failure(cause);
  });

  return (
    <section aria-busy={providers.pending} class={classes.page}>
      <div class={classes.content}>
        <header class={classes.pageHeader}>
          <h1 class={classes.pageTitle}>Providers</h1>
          <AddProvider />
        </header>
        {If(providersError, (message) => {
          return (
            <div role="alert" class={classes.notice}>
              <p title={message}>Couldn't load providers: {message}</p>
              <Button variant="outline" onClick={refreshProviders}>
                Retry
              </Button>
            </div>
          );
        })}
        {If(noneConnected, () => {
          return (
            <div class={classes.empty}>
              <span class={classes.emptyIcon}>
                <Icon name="extension" aria-hidden="true" />
              </span>
              <h2>Connect your first provider</h2>
              <p>
                Connect an account, add an API key, or configure a local model server. Its models
                will then be available in Chat.
              </p>
            </div>
          );
        })}
        <ProviderGroup
          id="providers-connected"
          heading="Connected"
          hint="Chat can use these now."
          profiles={connected}
        />
        <ProviderGroup
          id="providers-available"
          heading="Available"
          hint="Connect an account or add a key."
          profiles={available}
        />
        <p class={classes.footnote}>
          <Icon name="padlock" aria-hidden="true" />
          Credentials stay on this device.
        </p>
      </div>
    </section>
  );
}
