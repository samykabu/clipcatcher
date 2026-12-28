// A small picture of a canvas from its shapes, for Home and for lists of canvases. No titles: shapes only.
import type { CanvasSummary } from "../../api/index";
import { bounds } from "./logic.ts";

export function MiniCanvas({ summary }: { summary: CanvasSummary }) {
  const { nodes, groups } = summary.thumbnail, all = bounds([...groups, ...nodes]);
  return <svg className="cv-mini" viewBox={`${all.x - 30} ${all.y - 30} ${all.w + 60} ${all.h + 60}`} preserveAspectRatio="xMidYMid meet" role="img" aria-label={`Canvas ${summary.name}`}>
    {groups.map((box, i) => <rect key={"g" + i} x={box.x} y={box.y} width={box.w} height={box.h} rx="14" className="g" />)}
    {nodes.map((box, i) => <rect key={"n" + i} x={box.x} y={box.y} width={box.w} height={box.h} rx="8" className="n" />)}
  </svg>;
}
