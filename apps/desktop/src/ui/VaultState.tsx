// The symbol of a vault's state, and the state in words. The shape tells the state (shield, padlock, folder,
// warning sign); the colour only repeats it. Where no words stand beside the symbol, give it a `label`.
import { Icon } from "./Icon";
import { vaultLook } from "./vaultWords";
import type { VaultKind, VaultLike } from "./vaultWords";

const ICON = { open: "shield", locked: "lock", partial: "shield", plain: "folder", missing: "warn" } as const;

/**
 * `tile`: in a coloured square, for lists and cards. Without it the bare icon in the state's colour, for
 * the status bar and the vault button. `label` names it for screen readers and as a tooltip.
 */
export function VaultSymbol({ kind, size, tile, label }: { kind: VaultKind; size?: number; tile?: boolean; label?: string }) {
  return <span className={"vsym " + kind + (tile ? " t" : "")} data-state={kind} role={label ? "img" : undefined} aria-label={label} data-tip={label}>
    <Icon name={ICON[kind]} size={size ?? (tile ? 18 : 16)} /></span>;
}

/** Symbol and words together: "[shield] Encrypted, open now". */
export function VaultState({ vault, tile, words }: { vault: VaultLike; tile?: boolean; /** Other words than the state's own, such as running work. */ words?: string }) {
  const look = vaultLook(vault);
  return <span className="vstate"><VaultSymbol kind={look.kind} tile={tile} /><span>{words ?? look.words}</span></span>;
}
