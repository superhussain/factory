// Which open jobs the desktop card can open as a Paseo session, and the copy for each row.

export type JobSession = {
  id: string;
  project: string;
  title: string;
  server: string;
  agent: string;
};
export type SessionRow = JobSession & { host: string; online: boolean };

export const SESSIONS_TITLE = "Job sessions";
export const OPEN_SESSION = "Open session";
export const NO_SESSIONS =
  "No open job has a Paseo session on your hosts. This list refreshes once a minute.";

export function openableSessions(
  sessions: readonly JobSession[],
  hosts: readonly { serverId: string; label: string; status: string }[],
): SessionRow[] {
  return sessions.flatMap((session) => {
    const host = hosts.find((h) => h.serverId === session.server);
    return host ? [{ ...session, host: host.label, online: host.status === "online" }] : [];
  });
}

export function sessionDetail(row: SessionRow): string {
  return (row.title || row.id) + " on " + row.host + (row.online ? "" : " (offline)");
}

export function sessionLabel(id: string): string {
  return "Open session for " + id;
}
