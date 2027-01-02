import type { Command, ViewState } from "../bridge/types";

export type ChatActions = {
  command: Command;
  richView?: () => ViewState;
  select: (id: string) => void;
  openThread: (id: string) => void;
  replyTo?: (conversationId: string, messageId: string) => void;
  profile?: (accountId: string) => void;
  canProfile?: (accountId: string) => boolean;
  closeThread: () => void;
  setSeenSeq: (id: string, seq: number) => void;
  loadOlder: (id: string) => void;
  send: (id: string, body: string) => boolean | Promise<boolean>;
  sendAgain: (id: string) => void;
};
export type Editor = { kind: "category" | "channel" | "scope" | "dm" | "rename" | "add"; id?: string; scopeType?: "category" | "channel" };
