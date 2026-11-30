import type { AsyncCell } from "retend";
import { Icon, ModalHeading } from "squire-ui";

import type { SecretDraftStore } from "./PluginModalDrafts";
import { PluginSecretSetup } from "./PluginSecretSetup";
import type { PluginWithSecrets } from "./PluginSecretSetup";

import classes from "./Plugins.module.css";

interface PluginModalSecretsStepProps {
  plugins: AsyncCell<PluginWithSecrets[]>;
  secrets: SecretDraftStore;
}

export function PluginModalSecretsStep(props: PluginModalSecretsStepProps) {
  const { plugins, secrets } = props;

  return (
    <>
      <ModalHeading title="Add Secrets" subtitle="Some Plugins require secret keys to be used." />
      <PluginSecretSetup plugins={plugins} secrets={secrets} />
      <p class={classes.pluginSecretNote}>
        <Icon name="padlock" aria-hidden="true" />
        Secrets are stored locally and can be updated later.
      </p>
    </>
  );
}
