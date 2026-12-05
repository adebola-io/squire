import { Cell, For, If, onConnected } from "retend";
import { useResizeObserver } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";
import { FadeScroll, Button, Icon } from "squire-ui";

import type { ConversationMessage } from "@/platform/desktopEvents";
import { isOptimisticMessage, useChat } from "@/scopes/ChatScope";

import { epochStartTurn, messageText, toTurns, type Turn } from "./chatModel";
import { CompactionLine, RunBoundaryLine } from "./CompactionLine";
import { TurnView } from "./TurnView";

import classes from "./Chat.module.css";

/** Distance from the end within which the reader still counts as at the bottom. */
const PIN_SLACK_PX = 24;
/** After opening a chat or sending, late layout such as images still settles at the bottom. */
const SETTLE_MS = 1000;
/** Long enough for an inserted page to measure and render, short enough to release the hold. */
const PREPEND_SETTLE_MS = 400;
/** A held correction gives up this long after the click even if the page never reports back. */
const PREPEND_HOLD_MAX_MS = 1500;
/** How far from the end the reader has to be before the way back appears. */
const AWAY_PX = 480;

/** What the transcript looked like when earlier messages were requested. */
interface PrependBase {
  height: number;
  /** A turn that was on screen, and where it sat: the browser anchors on it when it can. */
  anchor: Element | null;
  anchorTop: number;
}

function useTranscriptState() {
  const { snapshot, selectedKey, sending, live, loadOlderMessages, loadingOlderMessages } =
    useChat();
  const scrollRef = Cell.source<HTMLElement | null>(null);
  const contentRef = Cell.source<HTMLElement | null>(null);
  // Animate messages created after the conversation opened; display existing messages without
  // entry animation.
  let shownSince = Date.now();
  // Derive all turn data synchronously from one snapshot to keep updates consistent.
  const turns = Cell.derived(() => {
    const current = snapshot.get();
    return current === null ? [] : toTurns(current.messages);
  });
  // Compaction is shown in the transcript itself: a line where the summary replaced the messages
  // above it, and the same line at the end while that summary is being written.
  const compacting = Cell.derived(() => live.get()?.kind === "compacting");
  const epochTurn = Cell.derived(() => {
    const current = snapshot.get();
    if (current === null) return -1;
    return epochStartTurn(turns.get(), current.conversation.activeEpochStartSeq);
  });
  // When every loaded turn was compacted (e.g. `activeEpochStartSeq > lastSeq`), draw the line
  // after the last turn once compaction is no longer actively running.
  const compactedAtEnd = Cell.derived(() => {
    const boundary = epochTurn.get();
    return !compacting.get() && boundary > 0 && boundary === turns.get().length;
  });
  // Animate messages created after the conversation opened (and optimistic sends); display
  // existing messages without entry animation.
  const isEntering = (message: ConversationMessage | undefined) => {
    return (
      message !== undefined &&
      (isOptimisticMessage(message) || Date.parse(message.createdAt) >= shownSince)
    );
  };

  // Opening a chat and sending a message land at the bottom. While the agent works, a reader
  // who is at the bottom stays there as the turn grows; scrolling up releases them, and
  // returning to the end pins them again. A finished answer does not pull the view.
  const working = Cell.derived(() => {
    return (
      sending.get() ||
      live.get() !== null ||
      snapshot.get()?.conversation.executionStatus === "running"
    );
  });
  // Only the reader moving up unpins. A position check alone is not enough: the scroll event
  // from our own jump to the end arrives after more content may have landed, and would read as
  // "not at the end". Growth below and our own jumps never move the view up.
  let pinned = true;
  let lastTop = 0;
  let settleUntil = 0;
  // Loading an earlier page inserts messages above the reader. This scroller does not get CSS
  // scroll anchoring, so remember the box before the page lands and add the new height to the
  // offset afterwards: the reader stays on the message they were reading.
  let olderBase: PrependBase | null = null;
  let olderHoldUntil = 0;
  // A message sent from this view gets a screen of room below it, so the reply grows into space
  // that is already there: the working line, the first log and the stream land without moving the
  // page. Once the reply outgrows the room, the transcript grows and following the end takes over.
  // The room stays until the next send or another chat, so a finished answer does not collapse it.
  const reserveLast = Cell.source(false);
  // Sent here: the bubble is still optimistic, or this view's send is still in flight.
  const sentHere = (messages: ConversationMessage[] | undefined) => {
    return messages !== undefined && (sending.peek() || messages.some(isOptimisticMessage));
  };
  const atEnd = (scroller: HTMLElement) => {
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= PIN_SLACK_PX;
  };
  const scrollToEnd = () => {
    const scroller = scrollRef.get();
    if (scroller !== null) scroller.scrollTop = scroller.scrollHeight;
  };
  // Far enough up that the newest message is out of sight: show the way back.
  const awayFromEnd = Cell.source(false);
  const jumpToEnd = () => {
    const scroller = scrollRef.get();
    if (scroller === null) return;
    pinned = true;
    answerLanded = false;
    settleUntil = performance.now() + SETTLE_MS;
    awayFromEnd.set(false);
    scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" });
  };
  let frame = 0;
  const toBottom = () => {
    pinned = true;
    settleUntil = performance.now() + SETTLE_MS;
    awayFromEnd.set(false);
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(scrollToEnd);
  };
  const onScroll = () => {
    const scroller = scrollRef.get();
    if (scroller === null) return;
    const top = scroller.scrollTop;
    awayFromEnd.set(scroller.scrollHeight - top - scroller.clientHeight > AWAY_PX);
    // The compensation only ever moves the view down, so a scroll that moves it up is the reader
    // taking over: drop the hold rather than fight them for the rest of the window.
    if (olderBase !== null && top < lastTop - 1) olderBase = null;
    if (atEnd(scroller)) {
      pinned = true;
    } else if (top < lastTop) {
      pinned = false;
    }
    lastTop = top;
  };
  // Keep the same content under the reader after a page is inserted above. The browser anchors
  // this itself while the turn it picked survives the insert, so correct only what still moved by
  // reading the turn we anchored on: adding the full height again would double the shift.
  const holdAcrossPrepend = (scroller: HTMLElement) => {
    if (olderBase === null) return;
    const added = scroller.scrollHeight - olderBase.height;
    if (added <= 0) return;
    olderBase.height = scroller.scrollHeight;
    const anchor = olderBase.anchor;
    const shift =
      anchor !== null && anchor.isConnected
        ? anchor.getBoundingClientRect().top - olderBase.anchorTop
        : added;
    if (Math.abs(shift) > 1) {
      scroller.scrollTop += shift;
      lastTop = scroller.scrollTop;
    }
    if (anchor !== null && anchor.isConnected) {
      olderBase.anchorTop = anchor.getBoundingClientRect().top;
    }
  };
  // Resize observations run after layout and before paint, so following never shows a frame
  // with the new content below the fold.
  const onContentResize = () => {
    const scroller = scrollRef.get();
    if (scroller === null) return;
    // The answer that ends a run lands where the reader is; it never pulls the view.
    if (answerLanded) {
      pinned = atEnd(scroller);
      return;
    }
    if (olderBase !== null) {
      if (performance.now() > olderHoldUntil) {
        olderBase = null;
      } else {
        holdAcrossPrepend(scroller);
        return;
      }
    }
    if (pinned && (working.get() || performance.now() < settleUntil)) {
      scrollToEnd();
      // Keep the window open while the transcript is still growing. A chat that takes a while to
      // paint (a big page, a computer over the network) would otherwise stop following mid-load and
      // leave the reader somewhere above the newest message.
      settleUntil = performance.now() + SETTLE_MS;
    } else {
      pinned = atEnd(scroller);
    }
  };
  // Hold the adjustment while the page loads, then long enough for the render to land.
  loadingOlderMessages.listen((loading) => {
    if (loading) {
      olderHoldUntil = Number.POSITIVE_INFINITY;
    } else if (olderBase !== null) {
      olderHoldUntil = performance.now() + PREPEND_SETTLE_MS;
    }
  });

  selectedKey.listen(() => {
    shownSince = Date.now();
  });
  // A new conversation opens at the bottom, and sending scrolls to the bottom. Replies and queue
  // drains are left to the browser's own anchoring; earlier pages are handled above.
  let shownConversation: string | null = null;
  // A new chat shows its first message under a stand-in conversation until the server creates the
  // real one; moving from that stand-in to the real chat is the same send, so it keeps the room.
  let shownDraft = false;
  const isDraft = (messages: ConversationMessage[] | undefined) => {
    return messages !== undefined && messages.length > 0 && messages.every(isOptimisticMessage);
  };
  let newestUserSeq = 0;
  let queuedCount = 0;
  // Set when a run's answer arrives in the open conversation, until the reader sends again.
  let answerLanded = false;
  let newestMessageId: string | null = null;
  const finalAnswerId = (messages: ConversationMessage[]) => {
    const last = messages.at(-1);
    if (last === undefined || last.role !== "assistant") return null;
    if ((last.toolCalls ?? []).length > 0 || messageText(last).trim() === "") return null;
    return last.id;
  };
  const newestUserSeqOf = (messages: ConversationMessage[]) => {
    return messages.reduce((newest, message) => {
      return message.role === "user" ? Math.max(newest, message.seq ?? 0) : newest;
    }, 0);
  };
  snapshot.listen((current) => {
    const id = current?.conversation.id ?? null;
    if (id !== shownConversation) {
      shownConversation = id;
      newestUserSeq = current === null ? 0 : newestUserSeqOf(current.messages);
      queuedCount = current?.queued.length ?? 0;
      newestMessageId = current?.messages.at(-1)?.id ?? null;
      answerLanded = false;
      reserveLast.set(sentHere(current?.messages) || (shownDraft && reserveLast.peek()));
      shownDraft = isDraft(current?.messages);
      toBottom();
      return;
    }
    if (current === null) return;
    const seq = newestUserSeqOf(current.messages);
    const queued = current.queued.length;
    const newest = current.messages.at(-1)?.id ?? null;
    if (seq > newestUserSeq) reserveLast.set(true);
    if (seq > newestUserSeq || queued > queuedCount) {
      answerLanded = false;
      toBottom();
    } else if (newest !== newestMessageId && finalAnswerId(current.messages) !== null) {
      answerLanded = true;
      settleUntil = 0;
    }
    newestMessageId = newest;
    newestUserSeq = seq;
    queuedCount = queued;
  });
  onConnected(scrollRef, (scroller) => {
    reserveLast.set(sentHere(snapshot.peek()?.messages));
    shownDraft = isDraft(snapshot.peek()?.messages);
    toBottom();
    scroller.addEventListener("scroll", onScroll, { passive: true });
    // A gesture always outranks a pending prepend correction.
    const releaseHold = () => {
      olderBase = null;
    };
    scroller.addEventListener("wheel", releaseHold, { passive: true });
    scroller.addEventListener("touchmove", releaseHold, { passive: true });
    scroller.addEventListener("keydown", releaseHold);
    return () => {
      cancelAnimationFrame(frame);
      scroller.removeEventListener("scroll", onScroll);
      scroller.removeEventListener("wheel", releaseHold);
      scroller.removeEventListener("touchmove", releaseHold);
      scroller.removeEventListener("keydown", releaseHold);
    };
  });
  // The view gets shorter when the composer grows with a multi-line draft. A reader at the
  // end keeps seeing the end instead of having the last lines slide under the composer.
  useResizeObserver(scrollRef, () => {
    if (pinned) scrollToEnd();
  });
  useResizeObserver(contentRef, onContentResize);

  const hasOlder = Cell.derived(
    () => snapshot.get()?.nextBefore !== null && snapshot.get() !== null,
  );
  const loadOlder = () => {
    const scroller = scrollRef.get();
    if (scroller !== null) {
      const anchor = [...(contentRef.get()?.children ?? [])].find((child) => {
        const rect = child.getBoundingClientRect();
        return rect.bottom > 0;
      });
      olderBase = {
        height: scroller.scrollHeight,
        anchor: anchor ?? null,
        anchorTop: anchor?.getBoundingClientRect().top ?? 0,
      };
      // Bounded, unlike the loading flag it used to trust: a page that never reports back must not
      // leave the transcript holding a stale position for the rest of the session.
      olderHoldUntil = performance.now() + PREPEND_HOLD_MAX_MS;
    }
    void loadOlderMessages();
  };
  const olderLabel = Cell.derived(() => {
    return loadingOlderMessages.get() ? "Loading earlier messages…" : "Show earlier messages";
  });
  return {
    scrollRef,
    contentRef,
    turns,
    compacting,
    compactedAtEnd,
    epochTurn,
    isEntering,
    hasOlder,
    loadOlder,
    olderLabel,
    loadingOlderMessages,
    awayFromEnd,
    jumpToEnd,
    reserveLast,
  };
}

interface TranscriptRowProps {
  turns: Cell<Turn[]>;
  index: Cell<number>;
  initial: Turn;
  entering: boolean;
  /** Index of the turn the current summary begins at, or -1. */
  epochTurn: Cell<number>;
  /** Optional run-start labels keyed by the opening turn's `id`. */
  runBoundaries?: Cell<Map<string, string>>;
  /** Whether the newest turn keeps room for its reply. */
  reserveLast: Cell<boolean>;
}

/**
 * One turn, with a compaction line and/or task run boundary above it when applicable. Each row
 * reads its boundaries itself, so updates move lines without rebuilding the list.
 */
function TranscriptRow(props: TranscriptRowProps) {
  const { turns, index, initial, entering, epochTurn, runBoundaries, reserveLast } = props;
  const startsEpoch = Cell.derived(() => epochTurn.get() === index.get());
  const runLabel = Cell.derived(() => runBoundaries?.get().get(initial.id) ?? null);
  // Everything above the line is what the summary stands in for, so it reads quieter.
  const archived = Cell.derived(() => epochTurn.get() > index.get());
  const reserved = Cell.derived(() => reserveLast.get() && index.get() === turns.get().length - 1);
  return (
    <>
      {If(startsEpoch, () => (
        <CompactionLine />
      ))}
      {If(runLabel, (label) => (
        <RunBoundaryLine label={label} />
      ))}
      <TurnView
        turns={turns}
        index={index}
        initial={initial}
        entering={entering}
        archived={archived}
        reserved={reserved}
      />
    </>
  );
}

export interface TranscriptProps {
  /** Optional run-start labels keyed by the opening turn's `id`, for task conversations. */
  runBoundaries?: Cell<Map<string, string>>;
  /** Optional content rendered inside the transcript when it has no turns yet. */
  empty?: () => JSX.Template;
  /** Optional item rendered at the end of the transcript list (e.g. task status). */
  footer?: () => JSX.Template;
}

export function Transcript(props: TranscriptProps = {}) {
  const { runBoundaries, empty, footer } = props;
  const {
    scrollRef,
    contentRef,
    turns,
    compacting,
    compactedAtEnd,
    epochTurn,
    isEntering,
    hasOlder,
    loadOlder,
    olderLabel,
    loadingOlderMessages,
    awayFromEnd,
    jumpToEnd,
    reserveLast,
  } = useTranscriptState();
  const isEmpty = Cell.derived(() => turns.get().length === 0);
  const emptyContent = empty !== undefined ? If(isEmpty, empty) : null;

  return (
    <div class={classes.transcriptFrame}>
      <FadeScroll ref={scrollRef} class={classes.transcriptScroll}>
        <ol ref={contentRef} class={classes.transcript}>
          {/* Load earlier transcript pages on demand. */}
          {If(hasOlder, () => (
            <li class={classes.earlierMessages}>
              <Button
                variant="outline"
                disabled={loadingOlderMessages}
                class={classes.earlierMessagesButton}
                onClick={loadOlder}
              >
                {olderLabel}
              </Button>
            </li>
          ))}
          {emptyContent}
          {For(
            turns,
            (item, index) => {
              // Keep turn DOM keyed by the first message while reading updated data by index.
              const entering = isEntering(item.users[0] ?? item.replies[0]);
              return (
                <TranscriptRow
                  turns={turns}
                  index={index}
                  initial={item}
                  entering={entering}
                  epochTurn={epochTurn}
                  runBoundaries={runBoundaries}
                  reserveLast={reserveLast}
                />
              );
            },
            { key: "id" },
          )}
          {/* While a summary is being written, or after compacting through the end, place the line at the end. */}
          {If(compacting, () => (
            <CompactionLine running />
          ))}
          {If(compactedAtEnd, () => (
            <CompactionLine />
          ))}
          {footer?.()}
        </ol>
      </FadeScroll>
      {If(awayFromEnd, () => (
        <button
          type="button"
          aria-label="Jump to the latest message"
          title="Jump to the latest message"
          class={classes.jumpToEnd}
          onClick={jumpToEnd}
        >
          <Icon name="arrowDown" aria-hidden="true" />
        </button>
      ))}
    </div>
  );
}
