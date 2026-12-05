import { Cell } from "retend";
import * as v from "valibot";

import { refKey, type ConversationRef } from "@/platform/deviceScope";
import { readStorageItem, writeStorageItem } from "@/platform/host";

const STORAGE_KEY = "squire:split-chats:v1";
export const MAX_SPLIT_PANES = 4;
/** Up to this many panes always share the stage's width; a fourth may scroll it sideways. */
export const MAX_FITTED_SPLIT_PANES = 3;
/** Narrowest a split pane may be resized or laid out once the stage may scroll. */
export const SPLIT_PANE_MIN_WIDTH_PX = 420;

/**
 * The narrowest one of `paneCount` panes may be on a stage `stageWidth` wide. Up to
 * `MAX_FITTED_SPLIT_PANES` panes shrink to fit instead of overflowing.
 */
export function splitPaneMinWidth(stageWidth: number, paneCount: number): number {
  if (paneCount > MAX_FITTED_SPLIT_PANES || paneCount <= 0) return SPLIT_PANE_MIN_WIDTH_PX;
  const dividers = paneCount - 1;
  return Math.min(SPLIT_PANE_MIN_WIDTH_PX, Math.max(0, stageWidth - dividers) / paneCount);
}

/**
 * Resolve each split pane's inline width in pixels from `stageWidth` and `ratios`, matching CSS
 * flexbox (`flex: <ratio> 1 0; min-inline-size: splitPaneMinWidth(...)`) minus the 1px dividers.
 */
export function splitPaneWidths(stageWidth: number, ratios: readonly number[]): number[] {
  const count = ratios.length;
  if (count === 0) return [];
  if (count === 1) return [Math.max(0, stageWidth)];
  const dividers = count - 1;
  const available = Math.max(0, stageWidth - dividers);
  const minW = splitPaneMinWidth(stageWidth, count);
  if (available <= minW * count) {
    return Array.from({ length: count }, () => minW);
  }
  const widths = Array.from({ length: count }, () => 0);
  const frozen = Array.from({ length: count }, () => false);
  let remaining = available;
  for (;;) {
    let flexSum = 0;
    for (let i = 0; i < count; i += 1) {
      if (!frozen[i]) flexSum += Math.max(0.01, ratios[i] ?? 1 / count);
    }
    if (flexSum <= 0) break;
    let frozeAny = false;
    for (let i = 0; i < count; i += 1) {
      if (frozen[i]) continue;
      const share = Math.max(0.01, ratios[i] ?? 1 / count) / flexSum;
      const width = remaining * share;
      if (width < minW) {
        widths[i] = minW;
        frozen[i] = true;
        remaining -= minW;
        frozeAny = true;
      } else {
        widths[i] = width;
      }
    }
    if (!frozeAny) break;
  }
  return widths;
}

export interface SplitGroup {
  id: string;
  /** 2 to `MAX_SPLIT_PANES` ordered unique conversations (local or paired device). */
  refs: ConversationRef[];
  /** Normalized positive ratios matching `refs.length`; equal shares when omitted. */
  ratios: number[];
  pinnedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface PruneSplitResult {
  dissolvedIds: string[];
  fallbackBySplit: Map<string, ConversationRef | null>;
}

const ConversationRefSchema = v.object({
  device: v.pipe(v.string(), v.minLength(1)),
  id: v.pipe(v.string(), v.minLength(1)),
});

const SplitGroupSchema = v.object({
  id: v.pipe(v.string(), v.minLength(1)),
  refs: v.array(ConversationRefSchema),
  ratios: v.optional(v.array(v.number())),
  pinnedAt: v.nullable(v.string()),
  createdAt: v.pipe(v.string(), v.minLength(1)),
  updatedAt: v.pipe(v.string(), v.minLength(1)),
});

const StoredSplitsSchema = v.array(SplitGroupSchema);

export function equalRatios(count: number): number[] {
  if (count <= 0) return [];
  const share = 1 / count;
  return Array.from({ length: count }, () => share);
}

function normalizeRatios(ratios: number[] | undefined, count: number): number[] {
  if (
    ratios === undefined ||
    ratios.length !== count ||
    ratios.some((value) => !Number.isFinite(value) || value <= 0)
  ) {
    return equalRatios(count);
  }
  const sum = ratios.reduce((acc, value) => acc + value, 0);
  if (!Number.isFinite(sum) || sum <= 0) return equalRatios(count);
  return ratios.map((value) => value / sum);
}

/** A group's panes without `key`'s; the others keep their proportions to each other. */
function withoutPane(group: SplitGroup, key: string): Pick<SplitGroup, "refs" | "ratios"> {
  const kept = group.refs.flatMap((ref, index) => (refKey(ref) === key ? [] : [index]));
  return {
    refs: kept.map((index) => group.refs[index]),
    ratios: normalizeRatios(
      kept.map((index) => group.ratios[index]),
      kept.length,
    ),
  };
}

function uniqueRefs(refs: ConversationRef[]): ConversationRef[] {
  const seen = new Set<string>();
  const result: ConversationRef[] = [];
  for (const ref of refs) {
    const key = refKey(ref);
    if (seen.has(key)) continue;
    seen.add(key);
    result.push({ device: ref.device, id: ref.id });
    if (result.length >= MAX_SPLIT_PANES) break;
  }
  return result;
}

function loadStoredSplits(): SplitGroup[] {
  const raw = readStorageItem("local", STORAGE_KEY);
  if (raw === null) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  const validated = v.safeParse(StoredSplitsSchema, parsed);
  if (!validated.success) return [];

  const seenIds = new Set<string>();
  const groups: SplitGroup[] = [];
  for (const item of validated.output) {
    if (seenIds.has(item.id)) continue;
    const refs = uniqueRefs(item.refs);
    if (refs.length < 2) continue;
    seenIds.add(item.id);
    groups.push({
      id: item.id,
      refs,
      ratios: normalizeRatios(item.ratios, refs.length),
      pinnedAt: item.pinnedAt,
      createdAt: item.createdAt,
      updatedAt: item.updatedAt,
    });
  }
  return groups;
}

function persistSplits(groups: SplitGroup[]): void {
  writeStorageItem("local", STORAGE_KEY, JSON.stringify(groups));
}

function generateSplitId(existing: SplitGroup[]): string {
  const taken = new Set(existing.map((group) => group.id));
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const candidate = crypto.randomUUID().replace(/-/g, "").slice(0, 10);
    if (!taken.has(candidate)) return candidate;
  }
  return crypto.randomUUID();
}

export type SplitChatStore = ReturnType<typeof createSplitChatStore>;

/** Persistent reactive store for horizontal split-chat groups. */
export function createSplitChatStore() {
  const groups = Cell.source<SplitGroup[]>(loadStoredSplits());

  const commit = (next: SplitGroup[]) => {
    groups.set(next);
    persistSplits(next);
  };

  /** A new split of 2 to `MAX_SPLIT_PANES` distinct conversations, or null when fewer than two remain. */
  const createSplit = (refs: ConversationRef[]): SplitGroup | null => {
    const cleaned = uniqueRefs(refs);
    if (cleaned.length < 2) return null;
    const current = groups.peek();
    const now = new Date().toISOString();
    const group: SplitGroup = {
      id: generateSplitId(current),
      refs: cleaned,
      ratios: equalRatios(cleaned.length),
      pinnedAt: null,
      createdAt: now,
      updatedAt: now,
    };
    commit([group, ...current]);
    return group;
  };

  const insertIntoSplit = (
    splitId: string,
    ref: ConversationRef,
    index: number,
  ): SplitGroup | null => {
    const current = groups.peek();
    const target = current.find((group) => group.id === splitId);
    if (target === undefined || target.refs.length >= MAX_SPLIT_PANES) return null;
    const key = refKey(ref);
    if (target.refs.some((existing) => refKey(existing) === key)) return null;

    const clampedIndex = Math.max(0, Math.min(index, target.refs.length));
    const nextRefs = [...target.refs];
    nextRefs.splice(clampedIndex, 0, { device: ref.device, id: ref.id });
    // The new pane takes an equal share; the others keep their proportions to each other.
    const share = 1 / nextRefs.length;
    const nextRatios = target.ratios.map((ratio) => ratio * (1 - share));
    nextRatios.splice(clampedIndex, 0, share);
    const updated: SplitGroup = {
      ...target,
      refs: nextRefs,
      ratios: normalizeRatios(nextRatios, nextRefs.length),
      updatedAt: new Date().toISOString(),
    };
    commit(current.map((group) => (group.id === splitId ? updated : group)));
    return updated;
  };

  const setRatios = (splitId: string, ratios: number[]): void => {
    const current = groups.peek();
    const target = current.find((group) => group.id === splitId);
    if (target === undefined || ratios.length !== target.refs.length) return;
    const normalized = normalizeRatios(ratios, target.refs.length);
    commit(
      current.map((group) => (group.id === splitId ? { ...group, ratios: normalized } : group)),
    );
  };

  const setPinned = (splitId: string, pinned: boolean): void => {
    const current = groups.peek();
    const target = current.find((group) => group.id === splitId);
    if (target === undefined) return;
    const pinnedAt = pinned ? new Date().toISOString() : null;
    if ((target.pinnedAt !== null) === pinned) return;
    commit(current.map((group) => (group.id === splitId ? { ...group, pinnedAt } : group)));
  };

  const separateSplit = (splitId: string): void => {
    const current = groups.peek();
    const next = current.filter((group) => group.id !== splitId);
    if (next.length === current.length) return;
    commit(next);
  };

  /** Take one pane out of a split. A split left with a single pane dissolves. */
  const removeFromSplit = (splitId: string, ref: ConversationRef): void => {
    const key = refKey(ref);
    const updatedAt = new Date().toISOString();
    commit(
      groups.peek().flatMap((group) => {
        if (group.id !== splitId) return [group];
        const rest = withoutPane(group, key);
        return rest.refs.length < 2 ? [] : [{ ...group, ...rest, updatedAt }];
      }),
    );
  };

  const pruneDeletedConversation = (ref: ConversationRef): PruneSplitResult => {
    const targetKey = refKey(ref);
    const current = groups.peek();
    const dissolvedIds: string[] = [];
    const fallbackBySplit = new Map<string, ConversationRef | null>();
    let changed = false;
    const next: SplitGroup[] = [];

    for (const group of current) {
      if (!group.refs.some((candidate) => refKey(candidate) === targetKey)) {
        next.push(group);
        continue;
      }
      changed = true;
      const rest = withoutPane(group, targetKey);
      if (rest.refs.length < 2) {
        dissolvedIds.push(group.id);
        fallbackBySplit.set(group.id, rest.refs[0] ?? null);
        continue;
      }
      next.push({ ...group, ...rest, updatedAt: new Date().toISOString() });
    }

    if (changed) commit(next);
    return { dissolvedIds, fallbackBySplit };
  };

  return {
    groups,
    createSplit,
    insertIntoSplit,
    setRatios,
    setPinned,
    separateSplit,
    removeFromSplit,
    pruneDeletedConversation,
  };
}
