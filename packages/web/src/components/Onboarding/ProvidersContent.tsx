import { Cell, For, If, Switch } from "retend";
import { Button, FadeScroll, Icon, isIconName } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { ChatGPTConnection } from "@/components/views/Settings/ChatGPTConnection";
import { ProfileForm } from "@/components/views/Settings/ProfileForm";
import { initialLetter } from "@/components/views/Settings/ProviderMark";
import { providerPath } from "@/components/views/Settings/settingsDevice";
import { SettingsProvider } from "@/components/views/Settings/SettingsScope";
import type { DesktopProviderProfile } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import { Footnote, KeyForm } from "./ProviderKeyForm";
import { ProviderRow } from "./ProviderRow";

import classes from "./Onboarding.module.css";

interface StepProps {
  next: () => void;
}

type Selection = { type: "profile"; profile: DesktopProviderProfile } | { type: "custom" };

/** Provider kinds listed first, in this order. */
const FEATURED = ["chatgpt", "openai", "anthropic", "google", "openrouter"];

/** The dialog's steps and the state they share, held apart from the wrapper below. */
function useProviderSteps(next: () => void) {
  const { providers, refreshProviders } = useChat();
  const selected = Cell.source<Selection | null>(null);
  const back = () => {
    refreshProviders();
    selected.set(null);
  };
  // The services most people start with first, as in the design, then the other built-in
  // services, then providers the person already added.
  const rows = Cell.derivedAsync(async (get) => {
    const { profiles } = await get(providers);
    const rank = (p: DesktopProviderProfile) => {
      const featured = FEATURED.indexOf(p.kind);
      if (featured !== -1) return featured;
      return p.builtin ? FEATURED.length : FEATURED.length + 1;
    };
    return [...profiles].sort((a, b) => rank(a) - rank(b));
  });
  const view = Cell.derived(() => {
    const current = selected.get();
    if (current === null) return "list";
    if (current.type === "custom") return "custom";
    if (current.profile.kind === "chatgpt") return "chatgpt";
    // A provider the user signs in to themselves has no key to paste here.
    return current.profile.takesApiKey ? "key" : "settings";
  });
  const chosen = () => {
    const current = selected.get();
    return current?.type === "profile" ? current.profile : null;
  };
  const backLink = () => (
    <button type="button" class={classes.backLink} onClick={back}>
      <Icon name="caret" aria-hidden="true" />
      Providers
    </button>
  );

  return Switch(view, {
    list: () => (
      <>
        <h1>Providers</h1>
        <p>Connect a model service to chat in Squire. You can add more later in Settings.</p>
        {If(providers.error, (error) => (
          <p role="alert" class={classes.error}>
            Couldn’t load providers: {error.message}{" "}
            <button type="button" class={classes.retryLink} onClick={refreshProviders}>
              Try again
            </button>
          </p>
        ))}
        <FadeScroll class={classes.scroller}>
          <ul class={classes.providerRows}>
            {For(
              rows,
              (profile) => (
                <ProviderRow
                  profile={profile}
                  select={() => selected.set({ type: "profile", profile })}
                />
              ),
              { key: "id" },
            )}
            <li>
              <button type="button" onClick={() => selected.set({ type: "custom" })}>
                <span aria-hidden="true" class={classes.customMark}>
                  <Icon name="extension" />
                </span>
                <span class={classes.rowText}>
                  <strong>Local or custom</strong>
                  <span>Connect a local model server</span>
                </span>
                <span class={classes.rowAction}>
                  Set up
                  <Icon name="caret" aria-hidden="true" class={classes.rowCaret} />
                </span>
              </button>
            </li>
          </ul>
        </FadeScroll>
        <Footnote />
        <div class={classes.actions}>
          <Button variant="outline" onClick={next}>
            Skip
          </Button>
          <Button onClick={next}>Continue</Button>
        </div>
      </>
    ),
    key: () => {
      const profile = chosen();
      if (profile === null) return null;
      const mark = isIconName(profile.icon) ? (
        <Icon name={profile.icon} />
      ) : (
        initialLetter(profile.displayName)
      );
      return (
        <>
          {backLink()}
          <h1>Connect {profile.displayName}</h1>
          <p>Add your {profile.displayName} API key to use its models in Chat.</p>
          <div class={classes.selectedProvider}>
            <span aria-hidden="true" class={classes.customMark}>
              {mark}
            </span>
            <span class={classes.rowText}>
              <strong>{profile.displayName}</strong>
              <span>API key connection</span>
            </span>
          </div>
          <KeyForm profile={profile} done={back} />
        </>
      );
    },
    settings: () => {
      const profile = chosen();
      if (profile === null) return null;
      const mark = isIconName(profile.icon) ? (
        <Icon name={profile.icon} />
      ) : (
        initialLetter(profile.displayName)
      );
      return (
        <>
          {backLink()}
          <h1>{profile.displayName}</h1>
          <p>{profile.displayName} signs in with your own account, so it is set up in Settings.</p>
          <div class={classes.selectedProvider}>
            <span aria-hidden="true" class={classes.customMark}>
              {mark}
            </span>
            <span class={classes.rowText}>
              <strong>{profile.displayName}</strong>
              <span>Account connection</span>
            </span>
          </div>
          <AppLink href={providerPath(profile.id, LOCAL_DEVICE)} class={classes.docLink}>
            Open Settings
          </AppLink>
          <div class={classes.actions}>
            <Button variant="outline" onClick={next}>
              Continue
            </Button>
          </div>
        </>
      );
    },
    chatgpt: () => (
      <>
        {backLink()}
        <h1>Connect ChatGPT</h1>
        <p>Use your ChatGPT subscription in Squire.</p>
        <FadeScroll class={classes.scroller}>
          <ChatGPTConnection />
        </FadeScroll>
        <Footnote />
        <div class={classes.actions}>
          <Button variant="outline" onClick={back}>
            Back to providers
          </Button>
        </div>
      </>
    ),
    custom: () => (
      <>
        {backLink()}
        <h1>Local or custom</h1>
        <p>Connect a local model server or another OpenAI-compatible service.</p>
        <FadeScroll class={classes.scroller}>
          <ProfileForm onSaved={back} onCancel={back} />
        </FadeScroll>
      </>
    ),
  });
}

/** Model providers, from a list to one provider's connection, inside one dialog. */
export function ProvidersContent(props: StepProps) {
  const { next } = props;
  // Onboarding is this computer's, including the settings pages it mounts here.
  const device = Cell.source<DeviceId>(LOCAL_DEVICE);
  const steps = useProviderSteps(next);

  return <SettingsProvider device={device}>{steps}</SettingsProvider>;
}
