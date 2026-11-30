import { Cell, Switch } from "retend";
import { Button, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { completeOnboarding } from "@/platform/desktopClient";
import { PluginStateProvider } from "@/scopes/PluginScope";
import { WorkspaceStateProvider } from "@/scopes/WorkspaceScope";

import { AccountStep } from "./AccountStep";
import { PluginContent } from "./PluginContent";
import { ProvidersContent } from "./ProvidersContent";
import { SetupDialog } from "./SetupDialog";
import { WelcomeBackdrop } from "./WelcomeBackdrop";
import { WorkspaceContent } from "./WorkspaceContent";

import classes from "./Onboarding.module.css";

type Step = "welcome" | "account" | "workspaces" | "providers" | "plugins" | "done";

/** First-run setup. `Shell` renders it only once Squire reports onboarding as pending. */
export function Onboarding() {
  const step = Cell.source<Step>("welcome");
  const completion = Cell.task(async (_: null) => {
    await completeOnboarding();
    step.set("done");
  });
  const failure = Cell.derived(() => {
    const error = completion.error.get();
    return error === null ? null : error.message || "Could not save onboarding progress.";
  });
  const finish = () => {
    if (!completion.pending.get()) void completion.runWith(null);
  };
  return (
    <>
      {Switch(step, {
        welcome: () => (
          <div data-color-scheme="dark" class={classes.welcome}>
            <WelcomeBackdrop />
            <div class={classes.welcomeContent}>
              <Icon name="squire" aria-hidden="true" class={classes.mark} />
              <h1>Squire works on your device</h1>
              <p>
                It reads, runs and edits inside the folders you add, using the models and plugins
                you enable.
              </p>
              <Button onClick={() => step.set("account")}>
                <Icon name="arrow" aria-hidden="true" />
                Get started
              </Button>
            </div>
          </div>
        ),
        account: () => <AccountStep next={() => step.set("workspaces")} />,
        workspaces: () => {
          const next = () => step.set("providers");
          return (
            <SetupDialog id="onboarding-workspaces" label="Workspaces" onClose={next}>
              <WorkspaceStateProvider>
                <WorkspaceContent next={next} />
              </WorkspaceStateProvider>
            </SetupDialog>
          );
        },
        providers: () => {
          const next = () => step.set("plugins");
          return (
            <SetupDialog id="onboarding-providers" label="Providers" fill onClose={next}>
              <ProvidersContent next={next} />
            </SetupDialog>
          );
        },
        plugins: () => (
          <SetupDialog id="onboarding-plugins" label="Plugins" fill onClose={finish}>
            <PluginStateProvider>
              <PluginContent finish={finish} finishing={completion.pending} />
            </PluginStateProvider>
          </SetupDialog>
        ),
        done: () => null,
      })}
      <ErrorToast error={failure} />
    </>
  );
}
