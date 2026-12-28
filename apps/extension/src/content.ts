type ClipPageSnapshot = {
  title: string;
  url: string;
  baseUrl: string;
  pageHtml: string;
  direction?: string;
  selection: { text: string; html: string };
};

/** Text for screen readers only: positioned, and cut to about one pixel. */
function clipperFeedIsUnseen(element: Element): boolean {
  const style = getComputedStyle(element);
  if (style.position !== "absolute" && style.position !== "fixed") return false;
  const { offsetWidth: width, offsetHeight: height } = element as HTMLElement;
  // Collapsed content has no box. It stays, as text the reader could open.
  if (!width || !height) return false;
  const cut = /^rect\(([-\d.]+)px,? ([-\d.]+)px,? ([-\d.]+)px,? ([-\d.]+)px\)$/.exec(style.clip)?.slice(1).map(Number);
  const inset = /^inset\(([\d.]+)%\)$/.exec(style.clipPath)?.[1];
  const unseen = (width <= 2 && height <= 2 && style.overflow !== "visible") || Number(inset) >= 50 ||
    (cut !== undefined && (cut[2]! - cut[0]! <= 1 || cut[1]! - cut[3]! <= 1));
  // Formulas keep their source in such a box.
  return unseen && !element.closest("math, .katex, .MathJax, mjx-container, pre, code") && !element.querySelector("math, pre, code");
}

/** The page without unseen text. Works on a copy that runs nothing, never on the page. */
function clipperFeedPageHtml(): string {
  const root = document.documentElement;
  const unseen: number[] = [];
  Array.from(root.querySelectorAll("*")).forEach((element, index) => {
    if (element !== document.body && clipperFeedIsUnseen(element)) unseen.push(index);
  });
  if (unseen.length === 0) return root.outerHTML;
  const copy = document.implementation.createHTMLDocument("").importNode(root, true);
  const elements = copy.querySelectorAll("*");
  unseen.map((index) => elements[index]).forEach((element) => element?.remove());
  return copy.outerHTML;
}

function clipperFeedReadPage(mode: import("./capture.js").CaptureMode | null): ClipPageSnapshot {
  const selection = mode === null || mode === "selection" ? window.getSelection() : null;
  const text = selection?.toString() ?? "";
  const fragment = document.createElement("template");

  if (selection && text.trim()) {
    for (let index = 0; index < selection.rangeCount; index++) {
      const range = selection.getRangeAt(index);
      let contents: Node = range.cloneContents();
      let ancestor = range.commonAncestorContainer;
      if (ancestor.nodeType !== Node.ELEMENT_NODE) ancestor = ancestor.parentNode ?? ancestor;

      // Preserve formatting that wraps the range, such as a partially selected link.
      while (ancestor instanceof Element && ancestor !== document.body && ancestor !== document.documentElement) {
        const wrapper = ancestor.cloneNode(false);
        wrapper.appendChild(contents);
        contents = wrapper;
        ancestor = ancestor.parentNode ?? document;
      }
      fragment.content.appendChild(contents);
    }
  }

  return {
    title: document.title,
    url: document.URL,
    baseUrl: document.baseURI,
    direction: getComputedStyle(document.documentElement).direction,
    pageHtml: text.trim() ? "" : clipperFeedPageHtml(),
    selection: { text, html: fragment.innerHTML },
  };
}
