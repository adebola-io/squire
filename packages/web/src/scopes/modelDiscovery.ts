import { Cell } from "retend";

import { discoverModels } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";

function createModelsCell(device: DeviceId, profileId: string) {
  return Cell.derivedAsync(async (_get, signal) => {
    return (await discoverModels(device, profileId, signal)).models;
  });
}

type ModelsCell = ReturnType<typeof createModelsCell>;

interface CacheEntry {
  revision: number;
  models: ModelsCell;
}

/** Discovery for one computer. Providers are configured on each computer, so a model list is
 * only meaningful on the computer it came from.
 */
export function createModelDiscoveryStore(device: DeviceId) {
  // Discovery cells live as long as the owning scope so a model picker can come and go without
  // refetching; this context releases them when the scope is torn down.
  const context = Cell.context();
  const cache = new Map<string, CacheEntry>();
  let revision = 0;

  const models = (profileId: string) => {
    const cached = cache.get(profileId);
    if (cached !== undefined) {
      if (cached.revision !== revision) {
        cached.revision = revision;
        cached.models.revalidate();
      }
      return cached.models;
    }
    const entry = {
      revision,
      models: Cell.runWithContext(context, () => createModelsCell(device, profileId)),
    };
    cache.set(profileId, entry);
    return entry.models;
  };
  const refresh = (profileId: string) => {
    const cached = cache.get(profileId);
    if (cached === undefined) {
      models(profileId);
      return;
    }
    cached.revision = revision;
    cached.models.revalidate();
  };
  const invalidate = () => {
    // Mark provider data stale and refresh on its next use.
    revision += 1;
  };
  const dispose = () => {
    cache.clear();
    context.destroy();
  };

  return { models, refresh, invalidate, dispose };
}

export type ModelDiscoveryStore = ReturnType<typeof createModelDiscoveryStore>;
