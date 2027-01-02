// Moving in time with the pointer, the wheel and the keys, the same in every chart: a drag moves, Ctrl or Cmd
// with the wheel and a pinch zoom where the pointer is, Shift with a drag chooses a part. Plain scrolling stays
// the page's.

import type { Window } from "./history.svelte";
import { ctrl, fill, t } from "./i18n/index.svelte";
import { MAC } from "./nav.svelte";
import type { Span } from "./span.svelte";

/** Where a chart draws its time: from `left` in its element, `width` wide (pixels). */
export interface Plot {
  left: number;
  width: number;
  window: Window;
}

/** So far the pointer may move in a click (pixels). */
const STILL = 3;

const within = (value: number, least: number, most: number) => Math.min(most, Math.max(least, value));

/** How it is done, in a sentence. */
export const movingHint = (): string => fill(t().charts.hint, { key: MAC ? "⌘" : ctrl() });

/** The time under the pointer. */
export function timeAt(el: Element, { left, width, window }: Plot, clientX: number): number {
  const part = within((clientX - el.getBoundingClientRect().left - left) / width, 0, 1);
  return window.from + part * (window.to - window.from);
}

/** For `{@attach ...}` on the element of a chart. */
export function moving(span: Span, plot: () => Plot) {
  return (el: HTMLElement) => {
    /** A trackpad's pinch in WebKit, which has events of its own: how wide the fingers were. */
    let pinch: number | null = null;
    const attached = new AbortController();
    const on = (type: string, listener: (e: never) => void, signal = attached.signal) =>
      el.addEventListener(type, listener as EventListener, { passive: false, signal });

    on("pointerdown", (down: PointerEvent) => {
      if (down.button || !down.isPrimary) return;
      const { width, window } = plot();
      const begin = timeAt(el, plot(), down.clientX);
      const held = new AbortController();
      let moved = false;
      el.setPointerCapture(down.pointerId);
      const move = (e: PointerEvent) => {
        const by = e.clientX - down.clientX;
        if (!moved && Math.abs(by) < STILL) return;
        moved = true;
        span.at = null;
        if (down.shiftKey) {
          const now = timeAt(el, plot(), e.clientX);
          span.choosing = { from: Math.min(begin, now), to: Math.max(begin, now) };
        } else {
          el.classList.add("moving");
          const time = (by / width) * (window.to - window.from);
          span.show(window.from - time, window.to - time);
        }
      };
      const up = () => {
        if (span.choosing) span.show(span.choosing.from, span.choosing.to);
      };
      const end = () => {
        held.abort();
        span.choosing = null;
        el.classList.remove("moving");
      };
      on("pointermove", move, held.signal);
      on("pointerup", up, held.signal);
      // After either end of it: the button let go, or the drag taken away.
      on("lostpointercapture", end, held.signal);
      attached.signal.addEventListener("abort", end, { signal: held.signal });
    });

    on("wheel", (e: WheelEvent) => {
      const line = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientHeight : 1;
      const [dx, dy] = [e.deltaX * line, e.deltaY * line];
      if (e.ctrlKey || e.metaKey) {
        // (Elsewhere than in WebKit a pinch comes as this.)
        e.preventDefault();
        if (pinch === null) span.zoom(timeAt(el, plot(), e.clientX), Math.exp(within(dy, -50, 50) * 0.01));
      } else if (Math.abs(dx) > Math.abs(dy)) {
        e.preventDefault();
        span.move(dx / plot().width);
      }
    });

    type Pinch = UIEvent & { scale: number; clientX: number };
    on("gesturestart", (e: Pinch) => {
      e.preventDefault();
      pinch = 1;
    });
    on("gesturechange", (e: Pinch) => {
      e.preventDefault();
      if (pinch === null || !e.scale) return;
      span.zoom(timeAt(el, plot(), e.clientX), pinch / e.scale);
      pinch = e.scale;
    });
    on("gestureend", () => (pinch = null));

    return () => attached.abort();
  };
}

/** The keys of a chart that has the focus: what they moved, or nothing. */
export function movedByKey(span: Span, e: KeyboardEvent): boolean {
  if (e.ctrlKey || e.metaKey || e.altKey) return false;
  const middle = span.at ?? (span.from + span.to) / 2;
  const moves: Record<string, () => void> = {
    "+": () => span.zoom(middle, 0.5),
    "=": () => span.zoom(middle, 0.5),
    "-": () => span.zoom(middle, 2),
    "0": () => span.last(),
  };
  if (e.shiftKey) Object.assign(moves, { ArrowLeft: () => span.move(-0.25), ArrowRight: () => span.move(0.25) });
  const move = moves[e.key];
  if (!move) return false;
  e.preventDefault();
  move();
  return true;
}
