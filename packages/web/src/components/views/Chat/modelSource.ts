import { Cell } from "retend";

import type { ModelRef } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";
import type { ModelDiscoveryStore } from "@/scopes/modelDiscovery";

type ChatState = ReturnType<typeof useChat>;

/** Where a model picker reads providers and models, and where a choice goes. */
export interface ModelSource {
  providers: ChatState["providers"];
  modelDiscovery: Pick<ModelDiscoveryStore, "models" | "refresh">;
  refreshProviders: () => void;
  selectedModel: ChatState["selectedModel"];
  selectModel: (model: ModelRef) => void;
  /** True while a choice cannot be applied, such as during a running turn. */
  blocked: Cell<boolean>;
}

/** The composer's source: the open conversation's next request. */
export function useChatModelSource(): ModelSource {
  const {
    providers,
    modelDiscovery,
    refreshProviders,
    selectedModel,
    selectModel,
    busy,
    snapshot,
  } = useChat();
  const blocked = Cell.derived(() => {
    return busy.get() || snapshot.get()?.conversation.executionStatus === "running";
  });
  return { providers, modelDiscovery, refreshProviders, selectedModel, selectModel, blocked };
}
