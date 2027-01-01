// Notes that another program puts into a protected folder: what the hub does by itself when it finds them.
// `window.__CF_MOCK__.arrive("Private", ["Budget 2027.md"])` starts it; see mock/index.ts.
import type { ArrivalItem, FolderArrivals } from "../../api/contract/clips";
import { makeClip } from "../data/make.ts";
import type { ProtectedRec, VaultData, World } from "./types";
import { fail } from "./util.ts";
import { changed, nowS, open } from "./world.ts";

export interface ArriveOptions {
  /** This note is open in another program until `w.freed` is called. */
  busy?: string;
  /** This note's name is taken: it is kept as "… 2.md". */
  taken?: string;
  /** For each note, in milliseconds. Default 300. */
  stepMs?: number;
}

const second = (name: string): string => name.replace(/(\.[^.]*)?$/, " 2$1");

export function arrive(w: World, path: string, names: string[], options: ArriveOptions = {}): void {
  const { v, d } = open(w);
  const p = d.protected.find((x) => !x.gone && x.path === path) ?? fail("not_found", "That folder is not protected.");
  const wanted = names.filter((name) => name !== options.busy);
  let done = 0;
  const say = (phase: FolderArrivals["phase"], items: ArrivalItem[], held = 0, total = names.length): void =>
    w.bus.emit("folder-arrivals", { vaultId: v.id, path: p.path, folderId: p.folderId, locked: p.locked, phase, done, total, held, items: p.locked ? [] : items });
  const item = (name: string, state: ArrivalItem["state"]): ArrivalItem => ({ path: name, state, reason: state === "held" ? "in_use" : null, keptAs: state === "done" && name === options.taken ? second(name) : null });
  const step = (): void => {
    if (w.openVaultId !== v.id || v.locked) return;
    if (done < wanted.length) {
      say("working", [...wanted.map((name, i) => item(name, i < done ? "done" : i < done + 2 ? "working" : "next")), ...(options.busy ? [item(options.busy, "next")] : [])]);
      done += 1;
      w.clock.setTimeout(step, options.stepMs ?? 300);
      return;
    }
    for (const name of wanted) seal(w, d, p, name === options.taken ? second(name) : name);
    if (wanted.length) p.recent.unshift({ at: nowS(w), kind: "encrypted", count: wanted.length, locked: p.locked, name: null });
    if (options.taken) p.recent.unshift({ at: nowS(w), kind: "kept_both", count: 1, locked: p.locked, name: second(options.taken) });
    const ended = wanted.map((name) => item(name, "done"));
    if (options.busy) {
      const busy = options.busy;
      p.held = 1;
      say("held", [...ended, item(busy, "held")], 1);
      w.freed = () => { w.freed = null; p.held = 0; arrive(w, p.path, [busy], { stepMs: options.stepMs }); };
    } else say("done", ended);
    changed(w, ["folders", "clips", "tags", "categories", "home"], { folder: p.path });
  };
  step();
}

/** In an open folder the note is a clip at once; in a locked one it waits for the unlock. */
function seal(w: World, d: VaultData, p: ProtectedRec, name: string): void {
  const clip = makeClip({ vault: `${p.folderId}/${w.seq += 1}`, title: name.replace(/\.md$/i, ""), folder: p.path, markdown: "A note from another program.\n", savedAt: nowS(w), read: false, picture: false });
  if (!p.locked) d.clips.push(clip);
  else {
    p.arrived += 1;
    p.hidden?.clips.push({ ...clip, folder: p.hidden.at });
  }
}
