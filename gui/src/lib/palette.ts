// The colours that tell nodes apart in a chart. Pure, unit-tested.

/** `--c1` to `--c8` in app.css: with more lines than that nobody tells them apart. */
export const LINES = 8;

/**
 * A colour for each of the nodes shown, eight at the most. A node among the first eight of all always has
 * its own, whichever others are shown with it.
 */
export function lineColors(all: number[], shown: number[]): Map<number, string> {
  const places = new Map<number, number>();
  const lines = shown.slice(0, LINES);
  for (const addr of lines) {
    const place = all.indexOf(addr);
    if (place >= 0 && place < LINES) places.set(addr, place);
  }
  const taken = new Set(places.values());
  const free = Array.from({ length: LINES }, (_, i) => i).filter((i) => !taken.has(i));
  for (const addr of lines) if (!places.has(addr)) places.set(addr, free.shift() ?? 0);
  return new Map([...places].map(([addr, place]) => [addr, `var(--c${place + 1})`]));
}
