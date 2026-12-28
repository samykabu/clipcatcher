// The editor's own icons: plain line drawings, 24 by 24.
const paths: Record<string, string> = {
  para: "M10 5v14M15 5v14M18 5h-8a4 4 0 0 0 0 8",
  heading: "M5 5v14M13 5v14M5 12h8M17 11l2.5-1.5V19",
  // One drawing per level, so the three heading entries of a menu can be told apart.
  h1: "M4 5v14M12 5v14M4 12h8M16.5 11l2.5-1.5V19",
  h2: "M4 5v14M12 5v14M4 12h8M16 11.500a2.300 2.300 0 1 1 4 1.600L16 19h4.500",
  h3: "M4 5v14M12 5v14M4 12h8M16 10h4.500l-2.600 3.400a2.700 2.700 0 1 1-2.200 4.300",
  h4: "M4 5v14M12 5v14M4 12h8M19.500 19V9.500L15.500 16h5.500",
  bold: "M7 5h6a3.5 3.5 0 0 1 0 7H7zM7 12h7a3.5 3.5 0 0 1 0 7H7z",
  italic: "M10 5h7M7 19h7M14 5l-4 14",
  strike: "M4 12h16M16 8c-.5-2-2-3-4-3-2.5 0-4 1.2-4 3 0 1.5 1 2.5 3 3.200M8 16c.5 2 2 3 4 3 2.5 0 4-1.2 4-3",
  hilite: "M14 4l6 6-8 8H7l-2-2 1-4zM3 21h18",
  code: "M8 7l-5 5 5 5M16 7l5 5-5 5",
  link: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.700l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.700l1-1",
  image: "M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4M8 9h.1",
  ul: "M9 6h12M9 12h12M9 18h12M4 6h.100M4 12h.100M4 18h.1",
  ol: "M10 6h11M10 12h11M10 18h11M4 4v4M3 12h2.500L3 15.500h2.500M3 18h2.500v3.500H3",
  task: "M4 4h6v6H4zM5.5 7l1.2 1.200L8.5 6M14 7h7M4 14h6v6H4zM14 17h7",
  quote: "M5 7h5v5H7.500l-1 4H4.500l1-4H5zM14 7h5v5h-2.500l-1 4h-2l1-4H14z",
  callout: "M4 5h16v11H9l-5 4zM12 8v3M12 13.500h.1",
  codeblock: "M3 5h18v14H3zM9.5 9l-3 3 3 3M14.5 9l3 3-3 3",
  table: "M3 5h18v14H3zM3 10h18M3 15h18M9 5v14M15 5v14",
  hr: "M3 12h18M8 6h8M8 18h8",
  undo: "M8 5L3 10l5 5M3 10h11a5.5 5.5 0 0 1 0 11h-4",
  redo: "M16 5l5 5-5 5M21 10H10a5.5 5.5 0 0 0 0 11h4",
  more: "M5 12h.100M12 12h.100M19 12h.1",
  down: "M6 9l6 6 6-6",
  puzzle: "M9 4h4v3a2 2 0 1 0 4 0h3v5h-2a2 2 0 1 0 0 4h2v4H4v-5h2a2 2 0 1 0 0-4H4V7h5z",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z",
  source: "M8 7l-5 5 5 5M16 7l5 5-5 5M13.5 5l-3 14",
  clip: "M6 3h9l4 4v14H6zM15 3v4h4M9 12h7M9 16h5",
  info: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 11v6M12 7.500h.1",
  check: "M5 12l5 5 9-10",
  diagram: "M3 5h7v5H3zM14 14h7v5h-7zM10 7.500h4.500a2 2 0 0 1 2 2V14",
  pin: "M9 4h6l-1 6 3 3H7l3-3zM12 13v7",
};

export const iconNames = Object.keys(paths);

export function Icon({ name, size = 16 }: { name: string; size?: number }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={name === "more" ? 3 : 1.8}
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name] ?? paths.puzzle} /></svg>;
}
