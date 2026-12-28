// The small window that finds a clip to put on a canvas.
import { useEffect, useState } from "react";
import { links, toCommandError } from "../../api/index";
import type { LinkRef } from "../../api/index";
import { Dialog, Field, Icon, Spinner } from "../../ui/index";
import { folderLabel } from "../clips/words";

export function AddCard({ vaultId, have, onPick, onClose }: { vaultId: string; have: ReadonlySet<string>; onPick: (clip: LinkRef) => void; onClose: () => void }) {
  const [text, setText] = useState("");
  const [found, setFound] = useState<LinkRef[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    const timer = setTimeout(() => {
      links.clipTitles({ vaultId, text, limit: 20 }).then((list) => { if (current) { setFound(list); setProblem(null); } },
        (reason: unknown) => { if (current) { setFound([]); setProblem(toCommandError(reason).message); } });
    }, text ? 160 : 0);
    return () => { current = false; clearTimeout(timer); };
  }, [vaultId, text]);
  return <Dialog title="Add a clip to the canvas" icon="plus" onClose={onClose} width={460} easy>
    <Field icon="search" label="Find a clip by its title" placeholder="Find a clip by its title" value={text} data-autofocus onChange={(event) => setText(event.target.value)} />
    <div className="cv-pick" role="list" aria-label="Clips found">
      {found === null ? <Spinner label="Looking" /> : problem ? <p className="muted" role="alert">{problem}</p>
        : !found.length ? <p className="muted">{text ? "No clip has these words in its title." : "Type a few words of the title."}</p>
        : found.map((clip) => { const on = have.has(clip.id);
          return <div role="listitem" key={clip.id}><button type="button" className="lrow" disabled={on} onClick={() => onPick(clip)}>
            <Icon name={on ? "check" : "clip"} size={14} /><span className="tt"><span className="trunc" dir="auto">{clip.title}</span>
              <small className="muted" dir="auto">{on ? "On this canvas" : folderLabel(clip.folder)}</small></span></button></div>; })}
    </div>
  </Dialog>;
}
