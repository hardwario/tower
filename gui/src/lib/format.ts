// Formatting shared by the pages: relative times, durations, node addresses.

import { fill, i18n, plural, type Messages } from "./i18n/index.svelte";
import { errorCode, errorMessage, refusalCode } from "./api";

/** A Unix time in seconds as the date and the time, for where "3 min ago" is not enough. */
export function exactTime(ts: number | null): string | undefined {
  return ts === null ? undefined : new Date(ts * 1000).toLocaleString(i18n.locale);
}

/** "just now", "12 s ago", "3 min ago", ... for a Unix time in seconds; `null` is "never". */
export function ago(m: Messages, ts: number | null, nowMs: number = Date.now()): string {
  if (ts === null) return m.common.never;
  const s = Math.max(0, Math.floor(nowMs / 1000 - ts));
  if (s < 5) return m.time.now;
  if (s < 60) return fill(m.time.secondsAgo, { n: s });
  if (s < 3600) return fill(m.time.minutesAgo, { n: Math.floor(s / 60) });
  if (s < 86400) return fill(m.time.hoursAgo, { n: Math.floor(s / 3600) });
  return fill(m.time.daysAgo, { n: Math.floor(s / 86400) });
}

/** A countdown: "45 seconds", "2 minutes" (whole minutes from 2 minutes up). */
export function remaining(m: Messages, s: number): string {
  const n = Math.max(0, Math.round(s));
  return n >= 120 ? plural(m.units.minutes, Math.round(n / 60)) : plural(m.units.seconds, n);
}

/** An uptime in seconds as `1 d 02:03:04` / `02:03:04`. */
export function uptime(s: number): string {
  const d = Math.floor(s / 86400);
  const hms = [Math.floor(s / 3600) % 24, Math.floor(s / 60) % 60, Math.floor(s) % 60]
    .map((v) => String(v).padStart(2, "0"))
    .join(":");
  return d ? `${d} d ${hms}` : hms;
}

/** The address as the bridge writes it (`0x0000ab12`) without the leading zeros: `0xab12`. */
export function shortAddr(addr: string): string {
  const m = /^0x0*([0-9a-f]+)$/i.exec(addr);
  return m ? `0x${m[1].padStart(4, "0")}` : addr;
}

/** The byte length of a node name in UTF-8 (the registry allows 16). */
export function nameBytes(name: string): number {
  return new TextEncoder().encode(name).length;
}

export const NAME_MAX_BYTES = 16;

/**
 * A command's error for people: the known codes translated, the service's own words otherwise. A
 * translation may have them in it (`{message}`), where they say more than the code does.
 */
export function explain(m: Messages, e: unknown): string {
  const message = errorMessage(e);
  const text = lookup(m.refusals, refusalCode(e)) ?? lookup(m.errors, errorCode(e));
  return text ? fill(text, { message }) : message;
}

function lookup(texts: Record<string, string>, code: string | undefined): string | undefined {
  return code && Object.hasOwn(texts, code) ? texts[code] : undefined;
}

/** A message's time of day with milliseconds, `HH:MM:SS.mmm` (local time). */
export function clock(tsMs: number): string {
  const d = new Date(tsMs);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}.${String(d.getMilliseconds()).padStart(3, "0")}`;
}
