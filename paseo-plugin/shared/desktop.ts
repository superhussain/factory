export const DESKTOP_TITLE = "Open your factory board";
export const DESKTOP_OPEN = "Open board";
export const DESKTOP_EXTERNAL = "Open in your browser";
export const NO_WORKSPACE =
  "Open or create a workspace first. The board opens as a browser tab inside it.";
export const OPEN_FAILED = "Paseo could not open the board in a browser tab.";

export function desktopBody(host: string): string {
  return `Paseo desktop opens ${host} in a browser tab inside your latest workspace. Sign in there once. Paseo's browser keeps that sign-in until Cloudflare Access ends it.`;
}

export type Recent = { readonly lastPromptAt: string | null; readonly createdAt: string | null };

// Most recently active first.
export function recentFirst(a: Recent, b: Recent): number {
  const x = a.lastPromptAt ?? a.createdAt ?? "";
  const y = b.lastPromptAt ?? b.createdAt ?? "";
  return x < y ? 1 : x > y ? -1 : 0;
}
