// What a page shows when it has nothing, is still loading, or failed.
import { Component } from "react";
import type { ReactNode } from "react";
import { Button, cx } from "./controls";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";

/** A calm, centred message with up to a few actions. Use it for empty folders, no results, a missing vault. */
export function EmptyState({ icon = "folder", title, children, actions, detail }: {
  icon?: IconName; title: string; children?: ReactNode; actions?: ReactNode; detail?: ReactNode;
}) {
  return <div className="state"><div className="state-in"><div className="art"><Icon name={icon} size={56} /></div>
    <h2>{title}</h2>{children && <p>{children}</p>}{actions && <div className="acts">{actions}</div>}{detail}</div></div>;
}

/** Something went wrong. Says what, offers to try again, and keeps the technical text folded away. */
export function ErrorState({ title = "This could not be shown", message, detail, onRetry, actions }: {
  title?: string; message?: ReactNode; detail?: string; onRetry?: () => void; actions?: ReactNode;
}) {
  return <div className="state" role="alert"><div className="state-in"><div className="art" style={{ color: "var(--danger)" }}><Icon name="warn" size={56} /></div>
    <h2>{title}</h2>{message && <p>{message}</p>}
    <div className="acts">{onRetry && <Button kind="primary" icon="refresh" onClick={onRetry}>Try again</Button>}{actions}</div>
    {detail && <details><summary>Details</summary><pre>{detail}</pre></details>}</div></div>;
}

/** Grey shapes in place of cards while the first page loads. */
export function LoadingCards({ count = 8, label = "Loading" }: { count?: number; label?: string }) {
  return <div className="scroll" aria-busy="true" aria-label={label}><div className="cards">{Array.from({ length: count }, (_, i) =>
    <div className="card" key={i}><div className="pic skel" /><div className="cb"><div className="skel" style={{ height: 15, width: "86%" }} />
      <div className="skel" style={{ height: 12, width: "96%", marginTop: 9 }} /><div className="skel" style={{ height: 12, width: "60%", marginTop: 6 }} /></div></div>)}</div>
    <div className="more"><span className="spin" />{label}</div></div>;
}
/** Grey lines in place of rows. */
export function LoadingRows({ count = 6, label = "Loading" }: { count?: number; label?: string }) {
  return <div aria-busy="true" aria-label={label} style={{ padding: "8px 10px", display: "flex", flexDirection: "column", gap: 10 }}>
    {Array.from({ length: count }, (_, i) => <div key={i} className="skel" style={{ height: 12, width: `${92 - (i * 17) % 40}%` }} />)}</div>;
}
export function Spinner({ label }: { label?: string }) {
  return <span className="row" role="status"><span className="spin" />{label}</span>;
}
/** A line across the top of a page for trouble that does not stop the work. */
export function Banner({ kind = "warn", icon, title, children, actions }: {
  kind?: "warn" | "bad"; icon?: IconName; title: string; children?: ReactNode; actions?: ReactNode;
}) {
  return <div className={cx("banner", kind)} role="status"><Icon name={icon ?? "warn"} /><div className="bt"><b>{title}</b>{children}</div>
    {actions && <div className="row">{actions}</div>}</div>;
}

/** One broken part must not take the window with it. Log lines carry no content, only the error's name. */
export class Boundary extends Component<{ children: ReactNode; title?: string }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) { return { error }; }
  componentDidCatch(error: Error) { console.error("A part of the window failed:", error.name); }
  render() {
    return this.state.error ? <ErrorState title={this.props.title} message="The rest of the window still works." detail={this.state.error.name}
      onRetry={() => this.setState({ error: null })} /> : this.props.children;
  }
}
