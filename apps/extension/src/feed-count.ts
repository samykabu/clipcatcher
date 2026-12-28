/**
 * Runs in a page only after the owner allowed it on the settings page.
 * It counts feed links with the rules of the clip window and tells the
 * extension one number. No address, title or text leaves the page.
 */
import { scanFeedDocument } from "./detection.js";

const found = scanFeedDocument(document.URL);
const count = found.ok ? Math.min(99, found.feeds.length) : 0;
try {
  void chrome.runtime.sendMessage(count).catch(() => undefined);
} catch {
  // The extension was reloaded under this page. There is nobody to tell.
}
