// Home, the clip library, the clip page and the canvas inside the frame, on the browser mock.
// For development and for test/library-ui.test.mjs. Not part of the app.
//   npm run dev:mock, then /test-pages/library.html   ?theme=dark   ?mock=locked,slow   ?keep=1   ?open=clips|home|canvas
import { dataOf } from "../src/mock/engine/world";
import { createRoot } from "react-dom/client";
import "../src/styles/index.css";
import { EmptyState } from "../src/ui/index";
import { Shell, memoryStore, registerPage, setShellStore, setTheme, setVaultSlot, startShell } from "../src/shell/index";
import { registerLibrary } from "../src/views/clips/index";
import { useVault } from "../src/views/clips/vault";

const query = new URLSearchParams(location.search);
if (query.has("allClips")) {
  const mock = (window as Window & { __CF_MOCK__?: import("../src/mock/index").MockControl }).__CF_MOCK__;
  const personal = mock?.world.vaults.find(v => v.name === "Personal");
  if (mock && personal) dataOf(mock.world, personal).settings.clipsUnreadOnly = false;
}
setTheme(query.get("theme") === "dark" ? "dark" : "light");
if (!query.get("keep")) setShellStore(memoryStore());
startShell();
registerLibrary();
// The reader part owns articles; here a stand-in shows that the right page was asked for.
registerPage<{ id?: string }>({ id: "feeds.article", title: "Article", icon: "feed", same: (a, b) => a.id === b.id,
  component: ({ params }) => <div className="content"><EmptyState icon="feed" title="An article opens here">{`The reader part shows article ${params.id ?? ""}.`}</EmptyState></div> });
registerPage({ id: "feeds.articles", title: "All articles", icon: "feed",
  component: () => <div className="content"><EmptyState icon="feed" title="The feed reader opens here" /></div> });
setVaultSlot({
  useVault: () => { const { session } = useVault(); const v = session?.vault;
    return v ? { id: v.id, name: v.name, note: v.encryption === "none" ? "Not encrypted" : v.locked ? "Encrypted, locked" : "Encrypted, unlocked", brief: v.encryption === "none" ? undefined : "encrypted", path: v.path } : null; },
  menu: () => [],
});
const first = query.get("open");
const home = first === "clips" ? [{ view: "clips.library" }] : first === "canvas" ? [{ view: "canvas.canvas" }]
  : [{ view: "home.home" }, { view: "clips.library" }, { view: "canvas.canvas" }];
createRoot(document.getElementById("root")!).render(<Shell home={home} />);
