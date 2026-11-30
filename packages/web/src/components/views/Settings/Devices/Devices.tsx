import { Await, If } from "retend";

import { LoadingState } from "@/components/ui/LoadingState";

import { AddDevice } from "./AddDevice";
import { DevicesContent } from "./DevicesContent";
import { useDevices } from "./useDevices";

import pageClasses from "../Providers.module.css";

/** Paired devices, laid out as the provider list: one Add action, then grouped lists. */
export function Devices() {
  const model = useDevices();
  const unavailable = () => (
    <LoadingState region label="Fetching devices…" error={model.loadError} onRetry={model.retry} />
  );

  return (
    <section class={pageClasses.page}>
      <div class={pageClasses.content}>
        <header class={pageClasses.pageHeader}>
          <h1 class={pageClasses.pageTitle}>Devices</h1>
          <AddDevice model={model} />
        </header>
        <Await fallback={unavailable()}>
          {If(model.snapshot, {
            true: (data) => <DevicesContent model={model} data={data} />,
            false: unavailable,
          })}
        </Await>
      </div>
    </section>
  );
}
