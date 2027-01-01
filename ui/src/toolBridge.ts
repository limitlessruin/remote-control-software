import { useEffect, useRef } from "react";
import { sendNativeAction } from "./bridge";

export interface Listing {
  path: string;
  parent?: string;
  entries: { name: string; dir: boolean; size: number; modified?: number }[];
}

export type ToolEvent =
  | { type: "ready"; route: string }
  | { type: "error"; error: string }
  | { type: "output"; id: number; data: string }
  | { type: "listening"; id: number }
  | { type: "forwardError"; id: number; error: string }
  | { type: "progress"; id: number; bytes: number }
  | { type: "end"; id: number; data: Listing | "done" | "cancelled" | null; error?: string };

export interface PickedUploadItem {
  stagingId: string;
  name: string;
  size: number;
}

export type MobileFilesEvent =
  | { type: "picked"; items: PickedUploadItem[]; errors?: string[] }
  | { type: "interrupted"; reason: string };

declare global {
  interface Window {
    __rcsTools?: (events: ToolEvent[]) => void;
    __rcsMobileFiles?: (event: MobileFilesEvent) => void;
  }
}

let sequence = 0;
export const nextId = () => ++sequence;
export function send(op: string, params: Record<string, unknown> = {}) {
  sendNativeAction({ type: "tools", payload: { text: JSON.stringify({ op, ...params }) } });
}

const subscriptions = new Set<(event: ToolEvent) => void>();
export function dispatchEvents(batch: ToolEvent[]) {
  for (const event of batch) subscriptions.forEach((handle) => handle(event));
}

export function useToolEvents(callback: (event: ToolEvent) => void) {
  const ref = useRef(callback);
  ref.current = callback;
  useEffect(() => {
    const handler = (event: ToolEvent) => ref.current(event);
    subscriptions.add(handler);
    return () => {
      subscriptions.delete(handler);
    };
  }, []);
}
