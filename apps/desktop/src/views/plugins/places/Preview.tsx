import { useEffect, useRef, useState } from "react";
import { errorText, plugins, type PluginPreview, type PluginPreviewRequest, type PreviewShape } from "../../../api/index";
import { useTheme } from "../../../shell/index";
import { Button, IconButton } from "../../../ui/index";

const heights = { line: 86, wide: 245, square: 340, page: 470, tall: 540 };

export function Frame({ body, style, title, shape, paper, direction, format }: {
  body: string; style: string; title: string; shape: PreviewShape; paper: boolean; direction: 'ltr'|'rtl'; format:'html'|'svg';
}) {
  const [zoom, setZoom] = useState(100);
  const theme = useTheme();
  const tokens = getComputedStyle(document.documentElement);
  const vars = Object.entries({ text: "text", surface: "bg", accent: "accent", line: "line", font: "ui" })
    .map(([name, token]) => "--cf-" + name + ":" + tokens.getPropertyValue("--" + token)).join(";");
  // Only hub-cleaned fragments enter the sandbox. No messaging or same-origin access.
  const imageName = title.replaceAll("&","&amp;").replaceAll('"',"&quot;").replaceAll("<","&lt;");
  const content = format==="svg" ? `<div role="img" aria-label="${imageName}">${body}</div>` : body;
  const doc = `<!doctype html><html lang="${direction==="rtl"?"ar":"en"}" dir="${direction}"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
    <style>:root{${vars};--cf-size:14px;color-scheme:${paper ? "light" : theme};zoom:${zoom}%}
    body{font:var(--cf-size) var(--cf-font);overflow-wrap:anywhere}svg,img{max-width:100%}svg{max-height:${heights[shape]-18}px;display:block;margin:auto}
    ${style}</style><body>${content}</body></html>`;
  return <>
    <div className="pp-line"><IconButton icon="minus" label="Zoom out" disabled={zoom <= 50} onClick={() => setZoom(zoom-25)} />
      {zoom}%<IconButton icon="plus" label="Zoom in" disabled={zoom >= 200} onClick={() => setZoom(zoom+25)} /></div>
    <iframe sandbox="" title={title || "Preview"} srcDoc={doc} style={{ display:"block", width:"100%", border:0, height: heights[shape], maxHeight:"54vh", background:paper ? "Canvas" : "var(--bg)", colorScheme:paper ? "light" : theme }} />
  </>;
}

export function PluginPreviewFrame({ name, ...input }: Omit<PluginPreviewRequest, "theme"> & {name: string}) {
  const theme = useTheme();
  const request = JSON.stringify({ ...input, theme });
  const [answer, setAnswer] = useState<PluginPreview>();
  const [refresh, setRefresh] = useState(0);
  const failures = useRef(0);
  const [stop, setStop] = useState(false);
  useEffect(() => {
    setAnswer(undefined);
    if (stop || failures.current >= 3) return;
    function show(result:PluginPreview) {
      failures.current = result.kind==="failed" ? failures.current+1 : 0;
      setAnswer(result);
    }
    let live = true;
    const draw = setTimeout(() => {
      plugins.pluginPreview(JSON.parse(request)).then(result => {
        if (live) show(result);
      }, error => {
        if (live) show({kind:"failed", text:errorText(error)});
      }).finally(() => clearTimeout(timeout));
    }, 300);
    const timeout = setTimeout(() => {
      live = false;
      show({ kind:"failed", text:"The preview took too long." });
    }, 5300);
    return () => { live = false; clearTimeout(draw); clearTimeout(timeout); };
  }, [request, refresh, stop]);
  return <div className="pp-preview">
    <div className="pp-line"><strong>Preview</strong><span className="grow">Drawn by <bdi>{name}</bdi></span>
      <Button size="sm" icon="refresh" onClick={() => { failures.current=0; setStop(false); setRefresh(refresh+1); }}>Refresh</Button>
      {!stop && <Button size="sm" onClick={() => setStop(true)}>Stop</Button>}</div>
    {answer?.kind === "drawn" ? <Frame {...answer} direction={"direction" in input.input ? input.input.direction : "ltr"} /> :
      <p role="status">{stop ? "Preview stopped." : failures.current >= 3 ? "Preview paused after three failures. Refresh to try again." : answer ? answer.text || "Couldn’t draw this preview." : "Drawing preview…"}</p>}
  </div>;
}
