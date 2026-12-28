import { expired } from "../../api/client";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { errorText, listen, type EventMap, type EventName } from "../../api/index";
import { ErrorState, Spinner, toast } from "../../ui/index";

export function problem(error: unknown) {
  if (error !== expired) toast(errorText(error), { bad: true });
}

export function useEvent<E extends EventName>(name: E, handle: (event: EventMap[E]) => void) {
  const current = useRef(handle);
  current.current = handle;
  useEffect(() => {
    let active = true;
    const stop = listen(name, event => { if (active) current.current(event); });
    stop.catch(problem);
    return () => { active = false; void stop.then(off => off(), () => {}); };
  }, [name]);
}

export function useLoad<T>(load: () => Promise<T>, scope = "") {
  const [value, set] = useState<T>();
  const [error, fail] = useState("");
  const [version, update] = useState(0);
  function reload() { update(n => n + 1); }
  useEffect(() => {
    let active = true;
    fail("");
    load().then(data => { if (active) set(data); }, e => { if (active) fail(errorText(e)); });
    return () => { active = false; };
  }, [scope, version]);
  return { value, set, reload, pending: error ? <ErrorState message={error} onRetry={reload}/> : <Spinner/> };
}

export function useAction() {
  const [busy, set] = useState(false);
  function run(action: () => Promise<unknown>) {
    if (busy) return;
    set(true);
    void action().catch(problem).finally(() => set(false));
  }
  return { busy, run };
}

export function Row({ title, hint, children }: { title: ReactNode; hint?: ReactNode; children?: ReactNode }) {
  return <div className="pref-row"><div className="grow"><b dir="auto">{title}</b>
    {hint && <div className="muted">{hint}</div>}</div><div className="pref-actions">{children}</div></div>;
}

export function toggle<T>(items: T[], value: T) {
  return items.includes(value) ? items.filter(item => item !== value) : [...items, value];
}
