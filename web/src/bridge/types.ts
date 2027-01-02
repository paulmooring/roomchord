export type ActionKind = "settings" | "mod" | "remove" | "leave" | "transfer";
export type Member = {
  account_id: string;
  name: string;
  owner: boolean;
  moderator: boolean;
  toggle_mod: boolean;
  remove: boolean;
  transfer: boolean;
};
export type Request = { id: string; username: string; display_name: string };
export type SearchMatch = { message_id: string; conversation_id: string; parent_id?: string | null; label: string; seq: number; author: string; created_at: string; snippet: string };
export type ViewState = {
  link_previews?:boolean; preview_busy?:boolean; giphy_enabled?:boolean; gif_results?:{query:string;enabled:boolean;gifs:{title:string;url:string}[]} | null;
  mention_candidates?: {conversation_id:string;query:string;users:{account_id:string;username:string;display_name:string}[]} | null;
  mention_notice?: {conversation_id:string;message_id:string;seq:number} | null;
  pins_results?: {conversation_id: string; matches: SearchMatch[]} | null;
  search_results?: { matches: SearchMatch[]; next: string | null } | null;
  synchronized: boolean;
  generation: number;
  state: "connecting" | "member" | "pending" | "rejected" | "lobby";
  account_id?: string;
  username?: string | null;
  group_dm_max_participants?: number;
  command_outcome?: {request_id: string; kind: string; ok: boolean; message: string} | null;
  accessible_conversation_ids?: string[];
  community?: { id: string; name: string; settings: { approval_required?: boolean } };
  owner?: boolean;
  settings?: boolean;
  leave?: boolean;
  invite?: boolean;
  review?: boolean;
  roster?: Member[];
  queue?: Request[];
  feedback: string;
  action_busy: boolean;
  categories: Category[];
  uncategorized_channels: Conversation[];
  dms: Conversation[];
  group_dms: Conversation[];
  active_conversation: Pane | null;
  active_thread: ThreadPane | null;
  users: Participant[];
  can_manage_channels: boolean;
  roles: { id: string; name: string; system_kind?: string; permissions?: string[]; community_id: string }[];
  role_scopes: { role_id: string; scope_type: string; scope_id: string; permissions: string[] }[];
  error: string;
  connection_issue?: string | null;
  ephemeral?: boolean;
};

export type Participant = { account_id: string; display_name: string };
export type Category = {
  id: string; name: string; position: number; access_mode: string; can_manage: boolean; scope_permissions?: string[]; channels: Conversation[];
};
export type Conversation = {
  id: string; kind: "channel" | "dm" | "group_dm" | "thread"; name: string | null;
  description?: string;
  label: string; category_id?: string | null; position: number; access_mode?: string;
  participants: Participant[]; archived: boolean; can_send: boolean; can_manage: boolean; scope_permissions?: string[];
  read_seq: number; unread_count: number; has_unread: boolean; has_unread_threads: boolean;
};
export type Message = {
  message_id: string; seq: number; author_display_name: string; author_account_id?: string; created_at?: string; body: string;
  edited: boolean; deleted_at: string | null; deleted: boolean; can_edit: boolean; can_delete: boolean;
  version?:number; preview_checked?:boolean; preview?:{url:string;title:string;gif_base64?:string}|null;
  pinned?: boolean; can_react?: boolean; can_pin?: boolean; reactions?: { emoji: string; count: number; mine: boolean }[];
  can_start_thread: boolean; thread: { id: string; name: string; reply_count: number; archived: boolean; unread_count: number; has_unread: boolean } | null;
};
export type Pane = Conversation & {
  history_focus?:{id:string;seq:number}|null;
  messages: Message[]; history_loading?: boolean; history_exhausted?: boolean; history_error?: boolean; pending: { id: string; body: string; status: string }[];
};
export type ThreadPane = Pane & {
  parent_archived: boolean; can_archive: boolean; parent_message_id?: string | null;
  parent_message_preview: { body: string; deleted_at: string | null; deleted: boolean } | null;
};
export type CommandPayload = { type: string; [key: string]: unknown };
export type Command = (payload: CommandPayload) => boolean | Promise<boolean>;

export type ViewListener = (view: ViewState) => void;
export type SessionLostListener = () => void;
export type BootstrapState = { instance_url: string | null; has_token: boolean; ephemeral: boolean; allow_insecure_loopback?: boolean };
export type LogoutResult = { local_cleared: boolean; server_revoked: boolean };
export type LoginCredentials = { username: string; password: string; device_label?: string };
export type RegisterCredentials = LoginCredentials & { signup_code?: string; invite_token?: string };
export type AuthResult = { ok: boolean; status?: number; code?: string; has_token?: boolean; ephemeral?: boolean };

/** One chat session. Create a new bridge after disconnecting. */
export interface CoreBridge {
  connect(ticket: string, sessionLost: SessionLostListener): Promise<void>;
  disconnect(): void;
  reconnect(): Promise<void>;
  subscribe(listener: ViewListener): () => void;
  command: Command;
  action(kind: ActionKind, target?: string, enabled?: boolean): void;
  selectConversation(id: string): void;
  openThread(id: string): void;
  closeThread(): void;
  setSeenSeq(id: string, seq: number): void;
  markRead(id: string, seq: number): void;
  loadOlder(id: string): void;
  sendMessage(id: string, body: string): boolean | Promise<boolean>;
  sendAgain(id: string, confirm: () => boolean): void;
}

export type DeviceSession = {
  id: string;
  device_label?: string | null;
  created_at?: string | null;
  last_used_at?: string | null;
  expires_at?: string | null;
};
export type DeviceSessions = { current_session_id: string; sessions: DeviceSession[] };
export type ResetCredentials = { username: string; code: string; new_password: string };
