import type { Command } from "../bridge/types";

export type ChatActions = {
  command: Command;
  select: (id: string) => void;
  openThread: (id: string) => void;
  closeThread: () => void;
  setSeenSeq: (id: string, seq: number) => void;
  loadOlder: (id: string) => void;
  send: (id: string, body: string) => boolean | Promise<boolean>;
  sendAgain: (id: string) => void;
};
export type Editor = { kind: "category" | "channel" | "scope" | "dm" | "rename" | "add"; id?: string; scopeType?: "category" | "channel" };
