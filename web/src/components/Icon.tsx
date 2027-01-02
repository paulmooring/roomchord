import { For } from "solid-js";

const paths = {
  more: "M5 12h.01M12 12h.01M19 12h.01",
  panel: "M3 5h18v14H3z M9 5v14",
  settings: "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z M10 3h4l1 3 3 1 3 3-2 2 2 2-3 3-3 1-1 3h-4l-1-3-3-1-3-3 2-2-2-2 3-3 3-1z",
  chevron: "m9 6 6 6-6 6",
  plus: "M12 5v14M5 12h14",
  hash: "M10 3 6 21M18 3l-4 18M4 9h16M2 15h16",
  folder: "M3 6h7l2 2h9v12H3z M12 11v6M9 14h6",
  edit: "m4 16 11-11 4 4L8 20H4z M13 7l4 4",
  trash: "M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7M14 10v7",
  shield: "M12 3l8 3v6c0 4-4 7-8 9-4-2-8-5-8-9V6z",
  send: "m3 4 18 8-18 8 4-8z M7 12h14",
  close: "m6 6 12 12M18 6 6 18",
  thread: "M4 4h16v12H9l-5 4z M8 8h8M8 12h5",
  group: "M9 12a3 3 0 1 0 0-6 3 3 0 0 0 0 6z M3 20v-2a6 6 0 0 1 12 0v2 M16 6a3 3 0 0 1 0 6 M17 15a5 5 0 0 1 4 5",
};

export function Icon(props: { name: keyof typeof paths }) {
  return <svg class="graphite-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width={props.name === "more" ? "3" : "1.65"} stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d={paths[props.name]} /></svg>;
}

const colors = ["#63deac", "#a99bea", "#e9a36b", "#75b9eb", "#e490ac", "#d7c77e"];
function avatarHash(name: string) {
  return Array.from(name).reduce((value, char) => (Math.imul(value, 31) + char.charCodeAt(0)) >>> 0, 5381);
}
export function avatarColor(name: string) { return colors[avatarHash(name) % colors.length]; }
export function Avatar(props: { name: string }) {
  const hash = () => avatarHash(props.name);
  const cells = () => Array.from({ length: 25 }, (_, index) => {
    const x = index % 5, y = Math.floor(index / 5);
    return { x, y, filled: ((hash() >>> (y * 3 + Math.min(x, 4 - x))) & 1) === 1 };
  }).filter(cell => cell.filled);
  return <span class="pixel-avatar" aria-hidden="true" style={{ color: avatarColor(props.name) }}><svg viewBox="0 0 7 7" fill="currentColor" shape-rendering="crispEdges"><For each={cells()}>{cell => <rect x={cell.x + 1} y={cell.y + 1} width="1" height="1" />}</For></svg></span>;
}
