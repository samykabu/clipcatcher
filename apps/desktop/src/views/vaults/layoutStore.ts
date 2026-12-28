// Where the frame keeps a vault's tabs, splits and sizes: in the vault's own database, through the hub
// (`layout_get`, `layout_set`). Tab captions, folder names and search words of an encrypted vault are
// encrypted with it, and they come back after a restart. Nothing of a vault stays in the web view's
// storage: what older builds kept there is carried into the vault that is open and removed for all others.
import { sessionEpoch } from "../../api/session";
import { search as searchApi, views as viewsApi } from "../../api/index";
import { APP, localStore, type ShellStore } from "../../shell/index";
import { loadSaved } from "../search/model";

const PREFIX = "cf.shell/";
const LAYOUT = "/layout";
const keyOf = (scope: string) => PREFIX + encodeURIComponent(scope) + LAYOUT;

/** Takes every vault's layout out of the web view's storage. The app's own (no vault open) stays. */
export function forgetOldLayouts(): void {
  try {
    for (const key of Object.keys(localStorage)) if (key.startsWith(PREFIX) && key.endsWith(LAYOUT) && key !== keyOf(APP)) localStorage.removeItem(key);
  } catch { /* a closed storage holds nothing to forget */ }
}

/**
 * Searches an older build kept beside the layout move into the vault as it opens, not only when Search is
 * shown. A vault that has just been unlocked may refuse for a moment, so it is tried a few times.
 */
async function moveOldSearches(vaultId: string): Promise<void> {
  const epoch = sessionEpoch();
  const key = PREFIX + encodeURIComponent(vaultId) + "/searches";
  const waiting = () => { try { return localStorage.getItem(key) !== null; } catch { return false; } };
  for (let turn = 0; turn < 6 && waiting(); turn++) {
    if (turn) await new Promise((done) => setTimeout(done, 1500 * turn));
    if (epoch !== sessionEpoch()) return;
    await loadSaved(vaultId, { list: () => searchApi.searchesList({ vaultId }), save: (draft) => searchApi.searchSave({ vaultId, ...draft }),
      remove: (id) => searchApi.searchDelete({ vaultId, id }) }, vaultLayoutStore).catch(() => {});
  }
}

export const vaultLayoutStore: ShellStore = {
  async read(scope, key) {
    if (key !== "layout") return localStore.read(scope, key);
    if (scope === APP) { forgetOldLayouts(); return localStore.read(scope, key); }
    // An older build's copy is read before it is removed, so the tabs of the vault that opens are not lost.
    const old = await localStore.read(scope, key);
    forgetOldLayouts();
    void moveOldSearches(scope);
    try {
      const kept = (await viewsApi.layoutGet({ vaultId: scope })).layout;
      if (kept) return kept;
      if (old && typeof old === "object") await viewsApi.layoutSet({ vaultId: scope, layout: old as Record<string, unknown> });
    } catch { /* a hub that cannot answer costs only the memory of the tabs */ }
    return old;
  },
  async write(scope, key, value) {
    // An emptied list of old searches leaves no trace of the vault behind.
    if (key === "searches" && Array.isArray(value) && !value.length) { try { localStorage.removeItem(PREFIX + encodeURIComponent(scope) + "/searches"); } catch { /* nothing kept */ } return; }
    if (key !== "layout" || scope === APP) return localStore.write(scope, key, value);
    // The vault may have been locked or left a moment ago; then the last change is not kept.
    try { await viewsApi.layoutSet({ vaultId: scope, layout: value as Record<string, unknown> }); } catch { /* see above */ }
  },
  remove: (scope) => localStore.remove(scope),
};
