import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const source = path => readFileSync(new URL("../src/" + path, import.meta.url), "utf8");
// Words and rules that must be in the source. What can only be seen is not checked here: that the PDF
// preview shows its loading state and then painted sheets is watched in a browser (sheets.mjs, used by
// app-ui.test.mjs and test-pages/plugin-pages.test.mjs).
for (const [file, required] of [
  ["views/setup/index.tsx", "In your browser, open ClipCatcher and press Save."],
  ["views/vaults/Migration.tsx", "Encryption complete"],
  ["../../extension/scripts/render-store-images.mjs", "Choose where this clip goes. ClipCatcher can start there next time."],
  ["styles/controls.css", "var(--control)"],
  ["styles/collection.css", "scrollbar-width:thin"],
  ["editor/editor.css", ".cfe-em:dir(rtl)"],
  ["styles/base.css", "em:dir(rtl)"],
  ["editor/editor.css", ".cfe-source-note"],
  ["../../../plugins/clip-to-pdf/src/style.rs", "em:dir(rtl)"],
]) test("visual review " + required, () => assert.ok(source(file).includes(required)));
