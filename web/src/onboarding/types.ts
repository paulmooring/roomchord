import type { JSX } from "@solidjs/web";

export type AuthMode = "login" | "signup" | "invite" | "reset";
export type ChatProps = {
  instance: string;
  nativeInvitation?: () => JSX.Element;
  invitationPrompt?: JSX.Element;
  changeInstance?: () => void;
  signOut: () => void;
  sessionLost: () => void;
  initialTicket: string;
  invite: () => string | null;
  dismiss: () => void;
};
export type ChatRenderer = (props: ChatProps) => JSX.Element;
