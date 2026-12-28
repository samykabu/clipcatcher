// Small controls. Class names are the design's, so its CSS can be read side by side.
import { forwardRef, useState } from "react";
import type { ButtonHTMLAttributes, InputHTMLAttributes, ReactNode } from "react";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";

const cx = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(" ");
export { cx };

type ButtonProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type">;

/** A square button with only an icon. `label` is its name and its tooltip; `keys` shows in the tooltip. */
export const IconButton = forwardRef<HTMLButtonElement, ButtonProps & {
  icon: IconName; label: string; keys?: string; on?: boolean; pressed?: boolean; small?: boolean; badge?: number; size?: number;
}>(function IconButton({ icon, label, keys, on, pressed, small, badge, size, className, children, ...rest }, ref) {
  return <button ref={ref} type="button" className={cx("ib", (on ?? pressed) && "on", small && "sm", className)} aria-label={badge ? `${label}, ${badge}` : label}
    data-tip={label} data-key={keys} aria-keyshortcuts={keys?.replace("Ctrl", "Control")} aria-pressed={pressed} {...rest}>
    <Icon name={icon} size={size ?? (small ? 14 : 16)} />{badge ? <span className="badge" aria-hidden="true">{badge > 999 ? "999+" : badge}</span> : null}{children}
  </button>;
});

export const Button = forwardRef<HTMLButtonElement, ButtonProps & {
  kind?: "default" | "primary" | "quiet" | "danger"; size?: "sm" | "md" | "lg"; icon?: IconName; on?: boolean; submit?: boolean;
}>(function Button({ kind = "default", size = "md", icon, on, submit, className, children, ...rest }, ref) {
  return <button ref={ref} type={submit ? "submit" : "button"} className={cx("btn", kind === "primary" && "pri", kind === "quiet" && "quiet",
    kind === "danger" && "danger", size !== "md" && size, on && "on", className)} {...rest}>
    {icon && <Icon name={icon} size={size === "sm" ? 12 : 16} />}{children}</button>;
});

/** Two to five choices of which one is on. Arrow keys move between them. */
export function Segmented<T extends string>({ label, options, value, onChange }: {
  label: string; options: readonly { id: T; label: string; icon?: IconName }[]; value: T; onChange: (value: T) => void;
}) {
  return <div className="seg" role="radiogroup" aria-label={label} onKeyDown={(event) => {
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const at = options.findIndex((option) => option.id === value);
    const next = options[(at + step + options.length) % options.length]!;
    onChange(next.id);
    (event.currentTarget.children[options.indexOf(next)] as HTMLElement | undefined)?.focus();
  }}>{options.map((option) => <button key={option.id} type="button" role="radio" aria-checked={value === option.id}
    tabIndex={value === option.id ? 0 : -1} onClick={() => onChange(option.id)}>
    {option.icon && <Icon name={option.icon} size={14} />}{option.label}</button>)}</div>;
}

/** On or off. With `children` it becomes a whole row that can be clicked. */
export function Switch({ label, on, onChange, disabled, hint, children }: {
  label: string; on: boolean; onChange: (on: boolean) => void; disabled?: boolean; hint?: string; children?: ReactNode;
}) {
  const knob = <button type="button" className="sw" role="switch" aria-checked={on} aria-label={label} disabled={disabled}
    onClick={(event) => { event.stopPropagation(); onChange(!on); }} />;
  if (!children && !hint) return knob;
  return <div className="swrow" onClick={() => { if (!disabled) onChange(!on); }}>
    <span className="grow">{children ?? label}{hint && <small>{hint}</small>}</span>{knob}</div>;
}

export function Checkbox({ label, on, onChange, disabled, visible }: { visible?: boolean; label: string; on: boolean; onChange: (on: boolean) => void; disabled?: boolean }) {
  const control = <button type="button" className="chk" role="checkbox" aria-checked={on} aria-label={label} disabled={disabled}
    onClick={(event) => { event.stopPropagation(); onChange(!on); }}><Icon name="check" size={12} /></button>;
  return visible ? <label className="row">{control}<bdi>{label}</bdi></label> : control;
}

/** A small label. With `onClick` it is a button; with `onRemove` it has its own remove button. */
export function Chip({ children, kind, category, on, icon, onClick, onRemove, removeLabel, title }: {
  children: ReactNode; kind?: "warn" | "bad" | "dash"; category?: string; on?: boolean; icon?: IconName;
  onClick?: () => void; onRemove?: () => void; removeLabel?: string; title?: string;
}) {
  const className = cx("chip", kind, category !== undefined && "cat cat-" + category, on && "on");
  const inner = <>{icon && <Icon name={icon} size={12} />}{children}</>;
  if (onClick && !onRemove) return <button type="button" className={className} aria-pressed={on} data-tip={title} onClick={onClick}>{inner}</button>;
  return <span className={className} data-tip={title}>{onClick ? <button type="button" onClick={onClick}>{inner}</button> : inner}
    {onRemove && <button type="button" className="cx" aria-label={removeLabel ?? "Remove"} onClick={onRemove}><Icon name="x" size={10} /></button>}</span>;
}

export function Tag({ name, onClick }: { name: string; onClick?: () => void }) {
  return onClick ? <button type="button" className="tag" dir="auto" onClick={onClick}>#{name}</button> : <span className="tag" dir="auto">#{name}</span>;
}

/** A text field with an icon in front, as in search boxes. */
export const Field = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement> & { icon?: IconName; label: string }>(
  function Field({ icon, label, className, ...rest }, ref) {
    return <label className={cx("field", className)}>{icon && <Icon name={icon} />}<input ref={ref} aria-label={label} dir="auto" {...rest} /></label>;
  });

/** A named input with an optional hint and problem line under it. */
export function Labeled({ label, hint, problem, children }: { label: string; hint?: string; problem?: string | null; children: ReactNode }) {
  return <label className="lab">{label}{children}{hint && <span className="hint">{hint}</span>}
    {problem && <span className="problem" role="alert">{problem}</span>}</label>;
}

/** Shows a shortcut such as "Ctrl+Shift+F" as keys. */
export function Keys({ keys }: { keys: string }) {
  return <>{keys.split("+").map((key, i) => <kbd key={i}>{key}</kbd>)}</>;
}

/** The picture of a card. `clipped` cuts the corner: the mark of something saved to the vault. */
export function Pic({ src, alt = "", clipped, small, skeleton, children }: {
  src?: string | null; alt?: string; clipped?: boolean; small?: boolean; skeleton?: boolean; children?: ReactNode;
}) {
  // A picture that cannot be loaded (offline, refused, gone) leaves the plain box, never a broken-picture mark.
  const [failed, setFailed] = useState<string | null>(null);
  return <div className={cx("pic", clipped && "clipped", small && "sm", skeleton && "skel")}>
    {src && failed !== src ? <img src={src} alt={alt} loading="lazy" draggable={false} onError={() => setFailed(src)} /> : children}</div>;
}

/** A card with a picture, a title, a line of text and a meta line. Enter or a click opens it. */
export function Card({ title, text, meta, picture, clipped, read, current, open, onOpen, rtl, actions }: {
  title: string; text?: string; meta?: ReactNode; picture?: ReactNode; clipped?: boolean; read?: boolean; current?: boolean; open?: boolean;
  onOpen?: () => void; rtl?: boolean; actions?: ReactNode;
}) {
  return <article className={cx("card", read && "read", current && "cur", open && "open")} tabIndex={0} dir={rtl ? "rtl" : undefined} lang={rtl ? "ar" : undefined}
    onClick={onOpen} onKeyDown={(event) => { if (event.key === "Enter" && event.target === event.currentTarget) { event.preventDefault(); onOpen?.(); } }}>
    {picture !== undefined && <div className={cx("pic", clipped && "clipped")}>{picture}</div>}
    <div className="cb"><h3>{title}</h3>{text && <p>{text}</p>}{meta && <div className="meta">{meta}</div>}</div>{actions}
  </article>;
}
