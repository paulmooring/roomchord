import { api as browserApi, HttpError } from "../bridge/wasm";
import { nativeApi } from "../bridge/tauri";
import { errorText } from "../onboarding/errors";

export const communityApi = "__TAURI_INTERNALS__" in window ? nativeApi : browserApi;

export function permissionDenied(error: unknown) {
  return error instanceof HttpError && (error.status === 403 || error.status === 401);
}

export function communityError(error: unknown) {
  if (error instanceof HttpError) {
    if (error.status === 409) return "The invitation or request has already changed. Refresh to see the current state.";
    if (error.status === 404 && error.code !== "invalid_invite") return "The account or request is unavailable. Check the exact username or refresh.";
  }
  return errorText(error);
}

export type Invite = {
  id: string; kind: string; community_id: string; community_name?: string;
  created_by_account_id: string; target_account_id: string | null;
  created_at: string; expires_at: string | null; max_uses: number | null; uses_count: number;
};
