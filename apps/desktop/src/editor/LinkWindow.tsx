// The small window for a link (a web address, or another clip) and the one for a picture.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Layer, place } from "./popups";
import type { ClipChoice, PictureChoice } from "./types";

export interface LinkStart {
  text: string;
  target: string;
  existing: boolean;
  /** Open on "Another clip". */
  clip: boolean;
  at: { left: number; top: number; bottom: number };
}

function useWindow(at: LinkStart["at"], onCancel: () => void) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => { place(box.current!, at); }, [at]);
  const keys = (event: React.KeyboardEvent) => {
    event.stopPropagation();
    if (event.key === "Escape") { event.preventDefault(); onCancel(); }
    if (event.key !== "Tab") return;
    // Tab stays inside the window until it is answered.
    const stops = [...box.current!.querySelectorAll<HTMLElement>("button,input")].filter((stop) => stop.offsetParent && !stop.hasAttribute("disabled"));
    const index = stops.indexOf(document.activeElement as HTMLElement);
    if (event.shiftKey && index <= 0) { event.preventDefault(); stops.at(-1)?.focus(); }
    else if (!event.shiftKey && index === stops.length - 1) { event.preventDefault(); stops[0]?.focus(); }
  };
  return { box, keys };
}

export function LinkWindow({ start, findClips, onApply, onRemove, onCancel }: {
  start: LinkStart;
  findClips?: (query: string, signal: AbortSignal) => Promise<ClipChoice[]>;
  onApply(text: string, target: string): void;
  onRemove(): void;
  onCancel(): void;
}) {
  const [pane, setPane] = useState<"web" | "clip">(start.clip && findClips ? "clip" : "web");
  const [address, setAddress] = useState(start.clip ? "" : start.target);
  const [text, setText] = useState(start.text);
  const [query, setQuery] = useState("");
  const [clips, setClips] = useState<ClipChoice[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [pick, setPick] = useState(0);
  const { box, keys } = useWindow(start.at, onCancel);
  const first = useRef<HTMLInputElement>(null);
  useEffect(() => { first.current?.focus(); first.current?.select(); }, [pane]);
  useEffect(() => {
    if (pane !== "clip" || !findClips) return;
    const abort = new AbortController();
    setFailed(false);
    const timer = setTimeout(() => {
      findClips(query, abort.signal).then((found) => { if (!abort.signal.aborted) { setClips(found.slice(0, 8)); setPick(0); } },
        () => { if (!abort.signal.aborted) { setClips([]); setFailed(true); } });
    }, query ? 150 : 0);
    return () => { clearTimeout(timer); abort.abort(); };
  }, [pane, query, findClips]);

  const done = () => {
    if (pane === "clip") {
      const clip = clips?.[pick];
      if (clip) onApply(text.trim() || clip.title, clip.target);
      return;
    }
    const value = address.trim();
    if (!value) return first.current?.focus();
    onApply(text.trim() || value, /^(?:[a-z][a-z0-9+.-]*:|[#/.])/i.test(value) ? value : "https://" + value);
  };
  const listKeys = (event: React.KeyboardEvent) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const count = clips?.length ?? 0;
    if (count) setPick((pick + (event.key === "ArrowDown" ? 1 : count - 1)) % count);
  };
  return <Layer><div className="cfe-pop" role="dialog" aria-label="Link" ref={box} onKeyDown={(event) => { keys(event); if (event.key === "Enter") { event.preventDefault(); done(); } }}>
    {findClips && <div className="cfe-seg" role="group" aria-label="Link to">
      <button type="button" aria-pressed={pane === "web"} onClick={() => setPane("web")}>Web address</button>
      <button type="button" aria-pressed={pane === "clip"} onClick={() => setPane("clip")}>Another clip</button>
    </div>}
    {pane === "web" ? <>
      <label className="cfe-lab">Address<input className="cfe-input" ref={first} value={address} placeholder="https://" dir="ltr"
        onChange={(event) => setAddress(event.target.value)} /></label>
      <label className="cfe-lab">Text<input className="cfe-input" value={text} placeholder="Words to show" dir="auto"
        onChange={(event) => setText(event.target.value)} /></label>
    </> : <>
      <label className="cfe-lab">Find a clip<input className="cfe-input" ref={first} value={query} placeholder="Start typing a title" dir="auto"
        role="combobox" aria-expanded="true" aria-controls="cfe-clips" aria-activedescendant={clips?.length ? "cfe-clip-" + pick : undefined}
        onChange={(event) => setQuery(event.target.value)} onKeyDown={listKeys} /></label>
      <div className="cfe-clips" id="cfe-clips" role="listbox" aria-label="Clips">
        {clips === null ? <div className="cfe-empty">Looking…</div>
          : failed ? <div className="cfe-empty">The clips could not be listed.</div>
          : !clips.length ? <div className="cfe-empty">No clip with that title.</div>
          : clips.map((clip, index) => <button type="button" key={clip.target} id={"cfe-clip-" + index} role="option" tabIndex={-1}
              aria-selected={index === pick} className="cfe-clip" onMouseEnter={() => setPick(index)}
              onClick={() => onApply(text.trim() || clip.title, clip.target)}>
              <span dir="auto">{clip.title}</span>{clip.detail && <small dir="auto">{clip.detail}</small>}</button>)}
      </div>
    </>}
    <div className="cfe-row">
      <button type="button" className="cfe-btn cfe-sm cfe-quiet" onClick={onCancel}>Cancel</button>
      {start.existing && <button type="button" className="cfe-btn cfe-sm" onClick={onRemove}>Remove link</button>}
      <button type="button" className="cfe-btn cfe-sm cfe-pri" onClick={done} disabled={pane === "clip" && !clips?.length}>{start.existing ? "Change link" : "Add link"}</button>
    </div>
  </div></Layer>;
}

export function PictureWindow({ start, pick, onApply, onRemove, onCancel }: {
  start: LinkStart;
  pick?: () => Promise<PictureChoice | null>;
  onApply(description: string, target: string): void;
  onRemove(): void;
  onCancel(): void;
}) {
  const [address, setAddress] = useState(start.target);
  const [description, setDescription] = useState(start.text);
  const [problem, setProblem] = useState("");
  const { box, keys } = useWindow(start.at, onCancel);
  const first = useRef<HTMLElement>(null);
  useEffect(() => { first.current?.focus(); }, []);
  const choose = async () => {
    setProblem("");
    try {
      const chosen = await pick!();
      if (!chosen) return;
      setAddress(chosen.target);
      if (chosen.alt && !description) setDescription(chosen.alt);
    } catch { setProblem("The picture could not be added."); }
  };
  const done = () => { if (address.trim()) onApply(description.trim(), address.trim()); };
  return <Layer><div className="cfe-pop" role="dialog" aria-label="Picture" ref={box} onKeyDown={(event) => {
    keys(event);
    if (event.key === "Enter" && (event.target as HTMLElement).tagName === "INPUT") { event.preventDefault(); done(); }
  }}>
    {pick && <button type="button" className="cfe-btn" ref={first as React.RefObject<HTMLButtonElement>} onClick={choose}>Choose a picture…</button>}
    <label className="cfe-lab">{pick ? "Or its address" : "Address"}<input className="cfe-input" ref={pick ? undefined : first as React.RefObject<HTMLInputElement>}
      value={address} dir="ltr" placeholder="https:// or a file in the vault" onChange={(event) => setAddress(event.target.value)} /></label>
    <label className="cfe-lab">Description<input className="cfe-input" value={description} dir="auto" placeholder="For people who cannot see it"
      onChange={(event) => setDescription(event.target.value)} /></label>
    {problem && <div className="cfe-problem" role="alert">{problem}</div>}
    <div className="cfe-row">
      <button type="button" className="cfe-btn cfe-sm cfe-quiet" onClick={onCancel}>Cancel</button>
      {start.existing && <button type="button" className="cfe-btn cfe-sm" onClick={onRemove}>Remove picture</button>}
      <button type="button" className="cfe-btn cfe-sm cfe-pri" onClick={done} disabled={!address.trim()}>{start.existing ? "Change picture" : "Add picture"}</button>
    </div>
  </div></Layer>;
}
