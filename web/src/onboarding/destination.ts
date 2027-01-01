/** Keep the raw path check ahead of URL normalization, which removes dot segments. */
export type Destination = { origin: string; token?: string };

const tokenPattern = /^[A-Za-z0-9_-]+$/;

export function parseDestination(input: string, configured?: string, allowLoopback = false): Destination {
  const value = input.trim();
  if (configured && tokenPattern.test(value)) return { origin: configured, token: value };
  const match = /^(https?):\/\/([^/?#]+)(\/[^?#]*)?$/i.exec(value);
  if (!match || /[\s\\%\x00-\x1f\x7f]/.test(value) || match[2].includes("@")) throw new Error("invalid_instance");
  let url: URL;
  try { url = new URL(value); }
  catch { throw new Error("invalid_instance"); }
  if (url.username || url.password || !url.hostname || url.search || url.hash) throw new Error("invalid_instance");
  if (url.protocol !== "https:" && !(allowLoopback && url.protocol === "http:" && ["localhost", "127.0.0.1"].includes(url.hostname))) throw new Error("https_required");
  const rawPath = match[3] ?? "";
  if (rawPath === "" || rawPath === "/") return { origin: url.origin };
  const token = /^\/invite\/([A-Za-z0-9_-]+)$/.exec(rawPath)?.[1];
  if (!token) throw new Error("invalid_invite");
  return { origin: url.origin, token };
}

export function invitationToken(input: string, origin: string, allowLoopback = false): string {
  const destination = parseDestination(input, origin, allowLoopback);
  if (destination.origin !== origin) throw new Error("instance_changed");
  if (!destination.token) throw new Error("invalid_invite");
  return destination.token;
}
