// The frame of the new window. Parts import from here; see plan/cutting-mat-frontend.md.
export { Shell, flushLayout, startShell } from "./Shell";
export { shell, useLayout, useOpen } from "./api";
export { addPending, flushPending, markDiscard, unmarkDiscard } from "./pending.ts";
export type { Pending } from "./pending.ts";
export type { OpenOptions } from "./api";
export { Crumb, PageActions, PeekNav, RightPanel, StatusItem, useKeys, usePage, usePageTitle, useUnsaved } from "./context";
export { leftPanels, newItems, pages, registerPage, ribbonActions, rightPanels, setVaultSlot, sidebarSections, statusItems, useRegistry } from "./registry";
export type { LeftPanel, NewItem, PageDef, PageProps, RibbonAction, RightPanelDef, SidebarSection, StatusDef, VaultInfo, VaultSlot } from "./registry";
export { canonical, conflicts, keysOf, listCommands, pretty, registerCommand, runCommand, setKeys, subscribeCommands } from "./keys";
export type { Command } from "./keys";
export { APP, localStore, memoryStore, setShellStore, shellStore } from "./storage";
export type { ShellStore } from "./storage";
export { flipTheme, setTheme, setThemeKeeper, startTheme, themeChoice, useTheme } from "./theme";
export type { ThemeChoice } from "./theme";
export { curLoc, curTab, locOf } from "./layout";
export type { Layout, Loc, Pane, Tab } from "./layout";
