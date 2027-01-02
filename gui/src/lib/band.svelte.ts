// The radio band the gateway is on. Nobody publishes it, so a page that shows it asks (`read`).

import { api } from "./api";
import type { Band } from "./types";

/** What a board is set for until somebody changes it. */
export const DEFAULT_BAND: Band = "eu868";

class GatewayBand {
  /** `null` until the gateway has answered. */
  now = $state<Band | null>(null);
  /** The other one: there are two. */
  readonly other = $derived<Band>(this.now === "us915" ? "eu868" : "us915");

  async read(): Promise<void> {
    try {
      this.now = (await api.gatewayNetwork()).band;
    } catch {
      // The gateway is not there: the page says that already.
      this.now = null;
    }
  }

  async change(band: Band): Promise<void> {
    this.now = (await api.setGatewayBand(band)).band;
  }
}

export const gatewayBand = new GatewayBand();

/** The time zones of the United States and Canada, the old names of some too. */
const NORTH_AMERICA = new Set(
  `Adak Anchorage Atikokan Atka Blanc-Sablon Boise Cambridge_Bay Chicago Coral_Harbour Creston Dawson Dawson_Creek
  Denver Detroit Edmonton Fort_Nelson Fort_Wayne Glace_Bay Goose_Bay Halifax Indiana Indianapolis Inuvik Iqaluit
  Juneau Kentucky Knox_IN Los_Angeles Louisville Menominee Metlakatla Moncton Montreal New_York Nipigon Nome
  North_Dakota Pangnirtung Phoenix Puerto_Rico Rainy_River Rankin_Inlet Regina Resolute Shiprock Sitka St_Johns
  Swift_Current Thunder_Bay Toronto Vancouver Whitehorse Winnipeg Yakutat Yellowknife`.split(/\s+/),
);

/** Whether a computer with this time zone is where TOWER uses the other band: the United States and Canada. */
export function inNorthAmerica(timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone): boolean {
  const [area, place] = timeZone.split("/");
  return area === "US" || area === "Canada" || timeZone === "Pacific/Honolulu" || (area === "America" && NORTH_AMERICA.has(place));
}
