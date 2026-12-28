// Loaded by the dev server in mock mode, before the app starts. It does
// nothing when a real Tauri is there.
import { setClock } from "../views/clips/words.ts";
import { installMock, parseSwitches } from "./index.ts";

const target = window as unknown as Record<string, unknown>;
if (!target.__TAURI_INTERNALS__) {
  const mock = installMock(target, { switches: parseSwitches(window.location.search) });
  // "Today" on Home and "saved yesterday" on a card follow the sample data's day, not the computer's.
  setClock(() => mock.clock.now());
  console.info("[mock] ClipCatcher runs on sample data. Switches: ?mock=locked,offline,slow,errors,partial,firstRun,readOnly,noCatalog,damaged,update,whatsNew");
}
