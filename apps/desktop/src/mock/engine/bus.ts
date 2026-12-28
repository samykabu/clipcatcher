// The event side of the fake Tauri: callbacks and listeners, as `@tauri-apps/api/event` expects them.
import type { EventMap, EventName } from "../../api/contract/events";
import { clone } from "./util.ts";

type Callback = (payload: unknown) => void;

export interface Bus {
  transformCallback(callback?: Callback, once?: boolean): number;
  unregisterCallback(id: number): void;
  listen(event: string, handler: number): number;
  unlisten(event: string, eventId: number): void;
  /** Send to every listener of that name. The payload is copied, as it would be over the wire. */
  emitRaw(event: string, payload: unknown): void;
  emit<K extends EventName>(event: K, payload: EventMap[K]): void;
}

export function createBus(): Bus {
  const callbacks = new Map<number, { run: Callback; once: boolean }>();
  const listeners = new Map<string, Map<number, number>>();
  let nextCallback = 1;
  let nextListener = 1;
  const bus: Bus = {
    transformCallback(callback, once = false) {
      const id = nextCallback++;
      if (callback) callbacks.set(id, { run: callback, once });
      return id;
    },
    unregisterCallback(id) {
      callbacks.delete(id);
    },
    listen(event, handler) {
      const id = nextListener++;
      let map = listeners.get(event);
      if (!map) listeners.set(event, (map = new Map()));
      map.set(id, handler);
      return id;
    },
    unlisten(event, eventId) {
      const handler = listeners.get(event)?.get(eventId);
      listeners.get(event)?.delete(eventId);
      if (handler !== undefined) callbacks.delete(handler);
    },
    emitRaw(event, payload) {
      const map = listeners.get(event);
      if (!map) return;
      for (const [id, handler] of [...map]) {
        const cb = callbacks.get(handler);
        if (!cb) continue;
        if (cb.once) callbacks.delete(handler);
        try {
          cb.run({ event, id, payload: clone(payload) });
        } catch {
          // A listener that throws must not break the hub.
        }
      }
    },
    emit(event, payload) {
      bus.emitRaw(event, payload);
    },
  };
  return bus;
}
