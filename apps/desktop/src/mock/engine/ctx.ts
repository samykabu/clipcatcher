// The shape of the handler table. One entry per command of the contract, so a
// change of the contract breaks the build here.
import type { CommandName, In, Out } from "../../api/contract/commands";
import type { World } from "./types";

export type Handler<K extends CommandName> = (input: In<K>, w: World) => Out<K> | Promise<Out<K>>;
export type Handlers = { [K in CommandName]: Handler<K> };
/** What one area file gives. */
export type SomeHandlers = Partial<Handlers>;
