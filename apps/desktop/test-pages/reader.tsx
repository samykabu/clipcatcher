// The reader part inside the frame, on the mock backend, for the browser tests in test/reader-ui.test.mjs
// and for comparing with the design (test-pages/reader-shots.mjs). Not part of the app.
//   npm run dev:mock, then /test-pages/reader.html
//   ?big=5000 (thousands of made-up articles and results)   ?theme=light|dark   ?open=articles|manage|search|later|starred   ?keep=1 (remember tabs in localStorage)   ?mock=locked,offline,slow,errors
import { createRoot } from "react-dom/client";
import "../src/styles/index.css";
import { getSession, useSession } from "../src/views/feeds/data.ts";
import { ARTICLES, MANAGE, registerReader } from "../src/views/feeds/index";
import { SEARCH, registerSearch } from "../src/views/search/index";
import { installBig } from "./reader-big.ts";
import { Shell, memoryStore, pages, registerPage, setShellStore, setTheme, setVaultSlot, startShell, usePageTitle } from "../src/shell/index";
import type { PageProps } from "../src/shell/index";

const query = new URLSearchParams(location.search);
setTheme(query.get("theme") === "dark" ? "dark" : "light");
if (!query.get("keep")) setShellStore(memoryStore());
if (query.get("big")) installBig(Number(query.get("big")));
startShell();
registerReader();
registerSearch();
// The clip page belongs to the library part. Until both are in one build, a stand-in shows that the right clip was asked for.
function ClipStandIn({ params }: PageProps<{ id: string }>) {
  usePageTitle("Clip");
  return <div className="content"><div className="state"><div className="state-in"><h2>A clip opens here</h2><p data-clip-id={params.id}>The library part draws this page. Asked for clip {params.id}.</p></div></div></div>;
}
if (!pages.get("clips.clip")) registerPage<{ id: string }>({ id: "clips.clip", title: "Clip", icon: "file", component: ClipStandIn, same: (open, asked) => open.id === asked.id });
setVaultSlot({
  useVault: () => { const vault = useSession()?.vault; return vault ? { id: vault.id, name: vault.name, path: vault.path, note: vault.locked ? "Locked" : vault.encryption === "none" ? "Not encrypted" : "Encrypted, unlocked",
    brief: vault.encryption === "none" ? "not encrypted" : "encrypted" } : null; },
  menu: () => [],
});
const open = query.get("open") ?? "articles";
const home = open === "manage" ? [{ view: MANAGE, params: { tab: query.get("tab") ?? "feeds" } }] : open === "search" ? [{ view: SEARCH, params: { q: query.get("q") ?? "" } }]
  : [{ view: ARTICLES, params: { scope: { kind: open === "later" || open === "starred" ? open : "all" }, status: query.get("status"), q: "" } }];
Object.assign(window, { cfSession: getSession });
createRoot(document.getElementById("root")!).render(<Shell home={home} />);
