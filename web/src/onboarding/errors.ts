import { HttpError } from "../bridge/wasm";
import type { AuthResult } from "../bridge/types";

export function onboardingError(error: unknown): string {
  if (error instanceof TypeError) return "Could not reach the instance. Check your connection and try again.";
  if (error instanceof DOMException && error.name === "SecurityError") return "Could not verify the instance certificate. Check the address and trusted certificates.";
  const code = error instanceof HttpError ? error.code :
    error instanceof Error ? error.message : typeof error === "string" ? error : "";
  if (error instanceof HttpError && error.status === 429) return "Too many requests. Try again later.";
  switch (code) {
    case "invalid_instance": return "Enter a valid instance address or invitation link.";
    case "https_required": return "An HTTPS instance address is required.";
    case "instance_changed": return "This invitation or request belongs to another instance. Check the address.";
    case "invalid_invite": return "Invalid invitation";
    case "invalid_code": return "Invalid or expired signup code.";
    case "invalid_credentials": return "Invalid username or password.";
    case "invalid_username": return "Enter a valid username.";
    case "invalid_password": return "Choose a valid password.";
    case "username_taken": return "That username is already in use.";
    case "rate_limited": return "Too many requests. Try again later.";
    case "server_busy": return "The server is busy. Try again later.";
    case "tls_failure": return "Could not verify the instance certificate. Check the address and trusted certificates.";
    case "unreachable": return "Could not reach the instance. Check your connection and try again.";
    case "timeout": return "The request timed out. Check your connection and try again.";
    case "unhealthy_instance": return "The instance is not ready. Try again later.";
    case "missing_token": return "The server did not return a session. Try signing in again.";
    case "keyring_cleanup_failed": return "Could not remove the old credential from the system keyring. The local instance was cleared.";
    default: return "The request could not be completed. Check the connection and try again.";
  }
}

export function authError(result: AuthResult): string {
  if (result.status === 429) return onboardingError("rate_limited");
  return onboardingError(result.code);
}

export function errorText(error: unknown) {
  if (error instanceof HttpError) {
    if (error.code === "invalid_invite") return "Invalid invitation";
    if (error.status === 429) return "Too many requests. Try again later.";
    if (error.status === 403) return "Permission denied. Refresh and try again.";
    if (error.status < 500) return "Request rejected. Check the information and try again.";
  }
  return "Request outcome uncertain. Check the current state before trying again.";
}


export function resetError(error: unknown): string {
  const code = error instanceof HttpError ? error.code : typeof error === "string" ? error : "";
  if (code === "invalid_code" || code === "invalid_username" || code === "not_found") {
    return "Invalid or expired operator code. Ask your instance operator for a new code.";
  }
  return onboardingError(error);
}
