// The switches that put the mock into a special state. See ../index.ts for what each does.

export interface Switches {
  locked: boolean;
  cancelHello: boolean;
  offline: boolean;
  /** Delay of every answer in milliseconds. 0 is off. `true` means 1200. */
  slow: number;
  /** 0: off. 1: every command that changes something fails. N > 1: every Nth command fails. */
  errors: number;
  partial: boolean;
  firstRun: boolean;
  readOnly: boolean;
  noCatalog: boolean;
  /** Every locked protected folder is damaged: its key files are gone. */
  damaged: boolean;
  /** A newer version is on offer. */
  update: boolean;
  /** This is the first start after an update. */
  whatsNew: boolean;
}

export type SwitchChange = { [K in keyof Switches]?: Switches[K] | boolean };

export const DEFAULT_SWITCHES: Switches = {
  locked: false, cancelHello: false, offline: false, slow: 0, errors: 0, partial: false, firstRun: false, readOnly: false, noCatalog: false,
  damaged: false, update: false, whatsNew: false,
};
export const SLOW_MS = 1200;

const NAMES = Object.keys(DEFAULT_SWITCHES) as (keyof Switches)[];

export function applyChange(current: Switches, change: SwitchChange): Switches {
  const next: Switches = { ...current };
  for (const name of NAMES) {
    const value = change[name];
    if (value === undefined) continue;
    if (name === "slow") next.slow = value === true ? SLOW_MS : value === false ? 0 : Math.max(0, Number(value) || 0);
    else if (name === "errors") next.errors = value === true ? 1 : value === false ? 0 : Math.max(0, Math.floor(Number(value) || 0));
    else next[name] = Boolean(value);
  }
  return next;
}

/** Reads `?mock=locked,slow` or `?mock=slow:300,errors:5` from a page address. */
export function parseSwitches(search: string | undefined | null): SwitchChange {
  const change: Record<string, number | boolean> = {};
  const m = /[?&]mock=([^&#]*)/.exec(search ?? "");
  if (!m) return change;
  for (const part of decodeURIComponent(m[1] as string).split(",")) {
    const [name, value] = part.trim().split(":");
    if (!name || !(NAMES as string[]).includes(name)) continue;
    change[name] = value === undefined ? true : Number(value);
  }
  return change as SwitchChange;
}
