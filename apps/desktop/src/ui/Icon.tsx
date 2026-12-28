import { ICONS } from "./icons";
import type { IconName } from "./icons";
import { MARK_BOX, MARK_FULL, MARK_SMALL, MARK_TILE } from "./mark";

export type { IconName };

/** One icon of the set. Decorative: the control around it carries the name. */
export function Icon({ name, size = 16, className }: { name: IconName; size?: number; className?: string }) {
  // The paths are our own constants, never text from outside.
  return <svg className={className} width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4"
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" dangerouslySetInnerHTML={{ __html: ICONS[name] }} />;
}

/**
 * The app's mark, a chameleon catching a note. It takes the colour of the text around it, or with `tile`
 * it is the app icon in its own colours, which reads on any ground. The drawings are made by
 * apps/extension/scripts/render-icons.mjs.
 */
export function Mark({ size = 28, tile = false }: { size?: number; tile?: boolean }) {
  // The drawings are our own constants, never text from outside.
  return <svg width={size} height={size} viewBox={tile ? "0 0 1024 1024" : MARK_BOX} aria-hidden="true"
    dangerouslySetInnerHTML={{ __html: tile ? MARK_TILE : size < 48 ? MARK_SMALL : MARK_FULL }} />;
}
