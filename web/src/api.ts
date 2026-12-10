// The only place the board talks to the daemon: nothing else calls fetch or EventSource
// (`just lint` checks). Inside the Orca plugin panel, which has no network, this module is
// swapped for one that goes through plugin.request and the worker's panels.post messages.
// See PLAN.md §7.

export type Status = 'backlog' | 'todo' | 'in_progress' | 'in_review' | 'done' | 'canceled';
export type Priority = 'none' | 'urgent' | 'high' | 'medium' | 'low';

export interface Summary {
  id: string;
  title: string;
  status: Status;
  priority: Priority;
  assignee: string | null;
  projects: string[];
  labels: string[];
  parent: string | null;
  blocked: boolean;
  /** `live` while an Orca worktree works on it, `archived` once they are all archived. */
  orca: 'live' | 'archived' | null;
  pr: number | null;
}

export interface Detail extends Summary {
  description: string;
  created_by: string | null;
  created_at: string;
  updated_at: string;
  completed_at: string | null;
  children: Summary[];
  blocked_by: Summary[];
  blocking: Summary[];
  worktrees: Worktree[];
}

/** An Orca worktree started for an issue. */
export interface Worktree {
  worktree: string;
  /** Project key. */
  project: string;
  /** Orca's workspace status: todo, in-progress, in-review, completed, or a custom one. */
  status: string | null;
  pr: number | null;
  archived: boolean;
}

export interface OrcaState {
  connected: boolean;
  /** Why Orca can't be used right now. */
  problem: string | null;
  agents: { id: string; name: string; default: boolean }[];
  /** The last thing Orca refused, e.g. "SHO-12: Orca couldn't start it: …". */
  failure: string | null;
}

export interface Project {
  key: string;
  name: string;
  id: string;
  open: number;
  /** Orca's badge colour, for projects synced from Orca. */
  color: string | null;
}

export interface Label {
  name: string;
  color: string;
  issues: number;
}

/** Same shape as the CLI flags and saved views. */
export interface Filter {
  status?: string;
  project?: string;
  assignee?: string;
  label?: string;
  priority?: string;
  q?: string;
  parent?: string;
  ready?: boolean;
  view?: string;
}

export interface View {
  name: string;
  filter: Filter;
}

export interface Patch {
  title?: string;
  description?: string;
  status?: Status;
  priority?: Priority;
  /** `none` unassigns. */
  assignee?: string;
  /** `none` makes it top-level. */
  parent?: string;
  add_labels?: string[];
  remove_labels?: string[];
  add_projects?: string[];
  remove_projects?: string[];
  /** Board drag-and-drop: the issues it now sits between. */
  after?: string;
  before?: string;
}

export interface NewIssue {
  title: string;
  description?: string;
  projects?: string[];
  status?: Status;
  priority?: Priority;
  assignee?: string;
  labels?: string[];
  parent?: string;
}

/** The person at the board. Agents use their own names (SPOTS_ACTOR). */
export const ME = 'me';

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      credentials: 'same-origin',
      headers: body === undefined ? undefined : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "Can't reach the Spots daemon. Is `spots serve` running?");
  }
  // The session ended (token rotated, cookie cleared): reloading shows the sign-in form.
  if (res.status === 401 && path !== '/api/session') location.reload();
  const text = await res.text();
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = { error: text };
  }
  if (!res.ok) {
    const message = (data as { error?: string } | null)?.error ?? `${res.status} ${res.statusText}`;
    throw new ApiError(res.status, message);
  }
  return data as T;
}

function query(params: Record<string, string | boolean | undefined>): string {
  const pairs = Object.entries(params).filter(([, v]) => v !== undefined && v !== '' && v !== false);
  return new URLSearchParams(pairs.map(([k, v]) => [k, String(v)])).toString();
}

const seg = encodeURIComponent;

export const api = {
  /** true when signed in, false when the daemon wants a token. Throws if it can't be reached. */
  async session(): Promise<boolean> {
    try {
      await call('GET', '/api/session');
      return true;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return false;
      throw e;
    }
  },

  /** Issues in the board's manual order. */
  issues: (f: Filter) =>
    call<{ issues: Summary[] }>('GET', `/api/issues?${query({ ...f, order: 'board' })}`).then((r) => r.issues),
  issue: (id: string) => call<Detail>('GET', `/api/issues/${seg(id)}`),
  createIssue: (n: NewIssue) => call<Detail>('POST', '/api/issues', { ...n, created_by: ME }),
  updateIssue: (id: string, p: Patch) => call<Detail>('PATCH', `/api/issues/${seg(id)}`, p),
  deleteIssue: (id: string) => call<unknown>('DELETE', `/api/issues/${seg(id)}`),
  block: (id: string, by: string) => call<Detail>('PUT', `/api/issues/${seg(id)}/blocked-by/${seg(by)}`),
  unblock: (id: string, by: string) => call<Detail>('DELETE', `/api/issues/${seg(id)}/blocked-by/${seg(by)}`),

  projects: () => call<{ projects: Project[] }>('GET', '/api/projects').then((r) => r.projects),

  orca: () => call<OrcaState>('GET', '/api/orca'),
  /** Queues a worktree and agent in Orca; the issue's `worktrees` show it once Orca is done. */
  start: (id: string, agent?: string) => call<unknown>('POST', `/api/issues/${seg(id)}/start`, { agent }),
  activate: (worktree: string) => call<unknown>('POST', `/api/worktrees/${seg(worktree)}/activate`),
  labels: () => call<{ labels: Label[] }>('GET', '/api/labels').then((r) => r.labels),
  views: () => call<{ views: View[] }>('GET', '/api/views').then((r) => r.views),
  saveView: (name: string, f: Filter) => call<View>('PUT', `/api/views/${seg(name)}`, f),
  deleteView: (name: string) => call<unknown>('DELETE', `/api/views/${seg(name)}`),

  /**
   * Calls `onChange` whenever anyone writes anything: you, the CLI, an agent.
   * Bursts are coalesced, and a reconnect counts as a change since events may have been missed.
   * Returns a function that stops listening.
   */
  subscribe(onChange: () => void): () => void {
    const source = new EventSource('/api/events');
    let timer: number | undefined;
    const soon = () => {
      clearTimeout(timer);
      timer = window.setTimeout(onChange, 80);
    };
    source.onmessage = soon;
    source.onopen = soon;
    return () => {
      clearTimeout(timer);
      source.close();
    };
  },
};
