import { Cell, If, onSetup } from "retend";
import { Button } from "squire-ui";

import type { BrowserControl } from "@/platform/browserViewer";

import { BrowserSelectControl } from "./BrowserSelectControl";
import type { useBrowserViewer } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface Props {
  view: ReturnType<typeof useBrowserViewer>;
}

interface ViewportSize {
  width: number;
  height: number;
}

interface PickerControlProps {
  control: BrowserControl;
  style: Record<string, string>;
  onChange: (value: string) => void;
  onDismiss: () => void;
}

function positionStyle(control: BrowserControl, viewport: ViewportSize): Record<string, string> {
  const vw = Math.max(1, viewport.width);
  const vh = Math.max(1, viewport.height);
  const minWidthPct = Math.max(12, Math.min(80, (control.rect.width / vw) * 100));
  const alignRight = control.rect.x > vw * 0.55;
  const horizontal: Record<string, string> = alignRight
    ? {
        right: `${Math.max(0.5, Math.min(92, ((vw - (control.rect.x + control.rect.width)) / vw) * 100))}%`,
      }
    : {
        left: `${Math.max(0.5, Math.min(92, (control.rect.x / vw) * 100))}%`,
      };
  const bottomEdge = control.rect.y + control.rect.height;
  const openUpward = bottomEdge > vh * 0.62 && control.rect.y > vh * 0.35;
  if (openUpward) {
    const bottomPct = Math.max(1, Math.min(94, ((vh - control.rect.y) / vh) * 100));
    return {
      ...horizontal,
      bottom: `${bottomPct}%`,
      minWidth: `${minWidthPct}%`,
    };
  }
  const topPct = Math.max(1, Math.min(92, (bottomEdge / vh) * 100));
  return {
    ...horizontal,
    top: `${topPct}%`,
    minWidth: `${minWidthPct}%`,
  };
}

export function BrowserControlOverlay(props: Props) {
  const { view } = props;
  const { activeControl, viewport, selectControlOption, updateControlValue, dismissControl } = view;

  return If(activeControl, (control) => {
    const pos = positionStyle(control, viewport.get());
    if (control.kind === "select") {
      return (
        <BrowserSelectControl
          control={control}
          onSelect={selectControlOption}
          onDismiss={dismissControl}
          style={pos}
        />
      );
    }
    return (
      <PickerControlPopup
        control={control}
        onChange={updateControlValue}
        onDismiss={dismissControl}
        style={pos}
      />
    );
  });
}

function createPickerEmitter(
  kind: BrowserControl["kind"],
  initial: string,
  onChange: (value: string) => void,
) {
  let lastSent = initial;
  let pending: string | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const flush = () => {
    clearTimeout(timer);
    timer = undefined;
    if (pending !== null && pending !== lastSent) {
      lastSent = pending;
      onChange(pending);
    }
    pending = null;
  };
  const emitInput = (val: string) => {
    if (kind === "color") {
      pending = val;
      if (timer === undefined) timer = setTimeout(flush, 60);
      return;
    }
    if (val !== lastSent) {
      lastSent = val;
      onChange(val);
    }
  };
  const commit = (val: string) => {
    pending = val;
    flush();
  };
  const dispose = () => clearTimeout(timer);

  return { emitInput, commit, flush, dispose };
}

function PickerControlPopup(props: PickerControlProps) {
  const { control, style, onChange, onDismiss } = props;
  const inputRef = Cell.source<HTMLInputElement | null>(null);
  const current = Cell.source(control.value ?? "");
  const emitter = createPickerEmitter(control.kind, control.value ?? "", onChange);

  const dismissWithFlush = () => {
    emitter.flush();
    onDismiss();
  };
  const handleBackdropDown = (event: PointerEvent) => {
    event.preventDefault();
    event.stopPropagation();
    dismissWithFlush();
  };
  const stopEvent = (event: Event) => {
    event.stopPropagation();
  };
  const handleKeyDown = (event: KeyboardEvent) => {
    event.stopPropagation();
    if (event.key === "Escape" || event.key === "Enter") {
      event.preventDefault();
      dismissWithFlush();
    }
  };
  const handleInput = (event: Event) => {
    const val = (event.currentTarget as HTMLInputElement).value;
    if (val === current.get()) return;
    current.set(val);
    emitter.emitInput(val);
  };
  const handleChange = (event: Event) => {
    const val = (event.currentTarget as HTMLInputElement).value;
    current.set(val);
    emitter.commit(val);
  };

  onSetup(() => {
    queueMicrotask(() => {
      const el = inputRef.get();
      if (!el) return;
      el.focus({ preventScroll: true });
      if (control.kind !== "color") {
        try {
          el.showPicker?.();
        } catch {
          /* showPicker requires user activation in some browsers */
        }
      }
    });
    return () => emitter.dispose();
  });

  return (
    <div
      class={classes.controlBackdrop}
      onPointerDown={handleBackdropDown}
      onTouchStart={stopEvent}
      onTouchMove={stopEvent}
    >
      <div
        class={classes.controlPicker}
        onPointerDown={stopEvent}
        onClick={stopEvent}
        onTouchStart={stopEvent}
        onTouchMove={stopEvent}
        onKeyDown={handleKeyDown}
        style={style}
      >
        <input
          ref={inputRef}
          type={control.kind}
          value={current}
          min={control.min}
          max={control.max}
          step={control.step}
          aria-label={`Choose ${control.kind}`}
          class={classes.controlInput}
          onInput={handleInput}
          onChange={handleChange}
        />
        <Button
          variant="ghost"
          type="button"
          class={classes.controlDone}
          onClick={dismissWithFlush}
        >
          Done
        </Button>
      </div>
    </div>
  );
}
