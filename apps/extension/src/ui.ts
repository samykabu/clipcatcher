/** DOM helpers for the popup and the settings page. Page text only ever becomes text nodes and values. */

/** The website, and the part of it with the downloads for every system and how to install them. */
export const WEBSITE = "https://samykabu.github.io/clipcatcher/";
export const DOWNLOAD = `${WEBSITE}#windows`;

const SVG = "http://www.w3.org/2000/svg";

const ICONS = {
  folder: "M2 19V5Q2 4 4 4H9L12 7H20Q22 7 22 9V19Q22 20 20 20H4Q2 20 2 19Z",
  file: "M5 2H14L20 8V22H5Z M14 2V8H20 M9 12H16 M9 16H14",
  rss: "M4 4Q20 4 20 20 M4 10Q14 10 14 20 M6 19a1 1 0 1 1-2 0 1 1 0 1 1 2 0",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15L21 21",
  right: "M4 12H20M14 6L20 12 14 18",
  left: "M20 12H4M10 6L4 12 10 18",
  down: "M6 9L12 15 18 9",
  next: "M9 6L15 12 9 18",
  check: "M4 12L10 18 20 6",
  plus: "M12 5V19M5 12H19",
  open: "M13 4H20V11M20 4L10 14M9 5H4V20H19V15",
  refresh: "M20 5V11H14M20 11A8 8 0 1 0 19 16",
  undo: "M9 5L3 11 9 17M3 11H15Q21 11 21 18",
  warn: "M12 3L22 21H2Z M12 10V14M12 17V17.1",
  clip: "M9 13L16 6Q20 3 21 8Q21 9 19 11L10 20Q4 24 2 17Q2 14 4 12L14 2 M6 15L15 6",
  eye: "M2 12Q12-3 22 12Q12 27 2 12Z M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
  pc: "M3 4H21V17H3Z M12 17V21 M8 21H16",
  settings: "M4 6H14M18 6H20M4 12H8M12 12H20M4 18H12M16 18H20 M16 4V8 M10 10V14 M14 16V20",
  lock: "M6 11H18V21H6Z M8 11V7a4 4 0 0 1 8 0V11",
  shield: "M12 2L21 6V11Q21 18 12 22Q3 18 3 11V6Z M8 12L11 15L16 9",
  partial: "M12 2L21 6V11Q21 18 12 22Q3 18 3 11V6Z M12 2V22",
  vault: "M4 4H20V20H4Z M4 9H20 M10 13H14",
  tag: "M3 12V4H11L21 14 14 21Z M7.5 8V8.1",
  link: "M10 14a4 4 0 0 0 6 0l4-4a4 4 0 0 0-6-6l-1 1 M14 10a4 4 0 0 0-6 0l-4 4a4 4 0 0 0 6 6l1-1",
  person: "M16 8a4 4 0 1 1-8 0 4 4 0 1 1 8 0 M4 21a8 7 0 0 1 16 0",
  clock: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M12 7V12L15 14",
  info: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M12 11V16 M12 8V8.1",
  offline: "M3 4H21V17H3Z M8 21H16 M9 8L15 13 M15 8L9 13",
  pin: "M9 3H15L14 9 18 13H6L10 9Z M12 13V21",
  puzzle: "M4 8H9V6a2 2 0 1 1 4 0V8H18V13H20a2 2 0 1 1 0 4H18V21H4Z",
  site: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0 M3 12H21 M12 3Q7 12 12 21 M12 3Q17 12 12 21",
  grid: "M4 4H10V10H4Z M14 4H20V10H14Z M4 14H10V20H4Z M14 14H20V20H14Z",
  x: "M6 6L18 18M18 6L6 18",
} as const;

export type Icon = keyof typeof ICONS;
type Child = Node | string | false | undefined;
type Props = Record<string, string | number | boolean | undefined | ((event: never) => void)>;

/** Creates an element. Functions become listeners, booleans toggle an attribute. */
export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K, props: Props = {}, ...children: Child[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (typeof value === "function") node.addEventListener(name, value as (event: Event) => void);
    else if (value === true) node.setAttribute(name, "");
    else if (value !== undefined && value !== false) node.setAttribute(name, String(value));
  }
  node.append(...children.filter((child): child is Node | string => child !== undefined && child !== false));
  return node;
}

export function icon(name: Icon, size = 17): SVGSVGElement {
  const svg = document.createElementNS(SVG, "svg");
  const path = document.createElementNS(SVG, "path");
  for (const [key, value] of Object.entries({
    "aria-hidden": "true", width: size, height: size, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor",
    "stroke-width": 1.75, "stroke-linecap": "round", "stroke-linejoin": "round",
  })) svg.setAttribute(key, String(value));
  path.setAttribute("d", ICONS[name]);
  svg.append(path);
  return svg;
}

export function button(
  id: string, className: string, onClick: () => void, children: Child[], props: Props = {},
): HTMLButtonElement {
  return el("button", { id, type: "button", class: className, click: onClick, ...props }, ...children);
}

/** A link to the website. It opens in a tab of its own, so the page that is being clipped stays. */
export function webLink(id: string, className: string, href: string, text: string, size = 14): HTMLAnchorElement {
  return el("a", { id, class: className, href, target: "_blank", rel: "noopener noreferrer" }, text, icon("open", size));
}

/** Text of unknown direction, isolated so it cannot disturb what surrounds it. */
export function bdi(text: string, className?: string): HTMLElement {
  return el("bdi", { dir: "auto", class: className }, text);
}
