// Formatting shared by the pages: relative times, durations, node addresses.

import { fill, i18n, plural, type Messages } from "./i18n/index.svelte";
import { errorCode, errorMessage, refusalCode } from "./api";

/** A Unix time in seconds as the date and the time, for where "3 min ago" is not enough. */
export function exactTime(ts: number | null): string | undefined {
  return ts === null ? undefined : new Date(ts * 1000).toLocaleString(i18n.locale);
}

/** The day of a Unix time in seconds: "Friday 1 January". */
export function dayOf(ts: number): string {
  return new Date(ts * 1000).toLocaleDateString(i18n.locale, { weekday: "long", day: "numeric", month: "long" });
}

/** The time of day of a Unix time in seconds, to the second. */
export function timeOfDay(ts: number): string {
  return new Date(ts * 1000).toLocaleTimeString(i18n.locale);
}

/** A file's size: "6.4 MB". */
export function fileSize(bytes: number): string {
  const [unit, n] = bytes < 1e6 ? ["kB", bytes / 1e3] : bytes < 1e9 ? ["MB", bytes / 1e6] : ["GB", bytes / 1e9];
  return `${n.toLocaleString(i18n.locale, { maximumFractionDigits: n < 10 ? 1 : 0 })} ${unit}`;
}

/** "just now", "12 s ago", "3 min ago", ... for a Unix time in seconds; `null` is "never". */
export function ago(m: Messages, ts: number | null, nowMs: number): string {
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

/** How long something has run, in its largest unit: "3 days". */
export function runningFor(m: Messages, s: number): string {
  if (s < 7200) return plural(m.units.minutes, Math.floor(s / 60));
  if (s < 48 * 3600) return plural(m.units.hours, Math.floor(s / 3600));
  return plural(m.units.days, Math.floor(s / 86400));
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

/** The times of a chart: a short one under its axis, where midnight is a date and a whole hour says no minutes
 * if it says AM or PM, and the whole one at the pointer. */
export function chartTimes(locale: string): { tick: (ts: number) => string; moment: (ts: number) => string } {
  const format = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(locale, options);
  const date = format({ day: "numeric", month: "short" });
  const clock = format({ hour: "numeric", minute: "2-digit" });
  const hour = clock.resolvedOptions().hour12 ? format({ hour: "numeric" }) : clock;
  const moment = format({ weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });
  return {
    tick: (ts) => {
      const at = new Date(ts * 1000);
      return (at.getMinutes() ? clock : at.getHours() ? hour : date).format(at);
    },
    moment: (ts) => moment.format(ts * 1000),
  };
}
