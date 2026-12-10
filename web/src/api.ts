// The only place the board talks to the daemon: nothing else calls fetch or EventSource.
// Inside the Orca plugin panel (no network) this module is swapped for one that goes
// through plugin.request and the worker's panels.post messages. See PLAN.md §7.

function request(path: string, init?: RequestInit): Promise<Response> {
  return fetch(path, { credentials: 'same-origin', ...init });
}

/** true when signed in, false when the daemon wants a token. Throws if the daemon is unreachable. */
export async function session(): Promise<boolean> {
  const res = await request('/api/session');
  if (res.status === 401) return false;
  if (!res.ok) throw new Error(`session check failed: ${res.status}`);
  return true;
}
