import { expect, it } from "vitest";
import { inNorthAmerica } from "./band.svelte";

it("offers the other band where it is used", () => {
  for (const zone of [
    "America/New_York",
    "America/Vancouver",
    "America/Kentucky/Louisville",
    "America/North_Dakota/Center",
    "America/Yellowknife",
    "US/Eastern",
    "Pacific/Honolulu",
  ]) {
    expect(inNorthAmerica(zone), zone).toBe(true);
  }
  for (const zone of ["Europe/Prague", "America/Sao_Paulo", "America/Mexico_City", "Asia/Tokyo", "UTC"]) {
    expect(inNorthAmerica(zone), zone).toBe(false);
  }
});
