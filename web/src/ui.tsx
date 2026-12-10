import DOMPurify from 'dompurify';
import { marked } from 'marked';
import { type AnchorHTMLAttributes, useSyncExternalStore } from 'react';
import type { Priority, Status } from './api';
import { ME } from './api';

// ---------------------------------------------------------------- routing
// ponytail: history API plus the URL as the only router state; add a router library if routes outgrow this.

const onNavigate = (cb: () => void) => {
  addEventListener('popstate', cb);
  return () => removeEventListener('popstate', cb);
};

/** Re-renders on every navigation; returns the current URL. */
export function useUrl(): URL {
  return new URL(useSyncExternalStore(onNavigate, () => location.href));
}

export function go(to: string, replace = false) {
  if (to === location.pathname + location.search) return;
  history[replace ? 'replaceState' : 'pushState'](null, '', to);
  dispatchEvent(new PopStateEvent('popstate'));
}

/** The current page with some query parameters changed (`null` removes one). */
export function href(changes: Record<string, string | null>, path = location.pathname): string {
  const params = new URLSearchParams(path === location.pathname ? location.search : '');
  for (const [k, v] of Object.entries(changes)) {
    if (v === null) params.delete(k);
    else params.set(k, v);
  }
  const query = params.toString();
  return path + (query ? `?${query}` : '');
}

/** A real link (new tab, copy link work) that navigates without a reload. */
export function Link(props: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) {
  return (
    <a
      {...props}
      onClick={(e) => {
        props.onClick?.(e);
        if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        go(props.href);
      }}
    />
  );
}

export const STATUSES: Status[] = ['backlog', 'todo', 'in_progress', 'in_review', 'done', 'canceled'];
export const STATUS_NAME: Record<Status, string> = {
  backlog: 'Backlog',
  todo: 'Todo',
  in_progress: 'In progress',
  in_review: 'In review',
  done: 'Done',
  canceled: 'Canceled',
};
export const PRIORITIES: Priority[] = ['urgent', 'high', 'medium', 'low', 'none'];
export const PRIORITY_NAME: Record<Priority, string> = {
  urgent: 'Urgent',
  high: 'High',
  medium: 'Medium',
  low: 'Low',
  none: 'No priority',
};

/** Chalk colours for agents and projects. Amber is reserved for you. */
const CHALK = ['#6cc3ae', '#b7a0e6', '#e59cc4', '#84b4ea', '#a8c776'];
const AMBER = '#e8a33d';

function hashColor(name: string): string {
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return CHALK[h % CHALK.length];
}

/** Each person or agent keeps one colour everywhere on the board. */
export const actorColor = (name: string) => (name === ME ? AMBER : hashColor(name));
/** Orca's badge colour when the project comes from Orca. */
export const projectColor = (key: string, color?: string | null) => color ?? hashColor(key);
export const actorName = (name: string) => (name === ME ? 'You' : name);

/**
 * Who holds an issue: the board's one loud element. `pulse` plays once when someone
 * else (usually an agent) has just changed the issue.
 */
export function Spot({ actor, pulse, big }: { actor: string | null; pulse?: boolean; big?: boolean }) {
  const color = actor ? actorColor(actor) : undefined;
  const className = ['spot', !actor && 'empty', pulse && 'pulse', big && 'big'].filter(Boolean).join(' ');
  return (
    <span
      className={className}
      style={color ? { background: color, color } : undefined}
      role="img"
      aria-label={actor ? `Assigned to ${actorName(actor)}` : 'Unassigned'}
      title={actor ? actorName(actor) : 'Unassigned'}
    />
  );
}

export function StatusIcon({ status }: { status: Status }) {
  return (
    <svg className={`status-icon s-${status}`} viewBox="0 0 14 14" width="14" height="14" role="img" aria-label={STATUS_NAME[status]}>
      <circle
        cx="7"
        cy="7"
        r="5.5"
        fill={status === 'done' ? 'currentColor' : 'none'}
        stroke="currentColor"
        strokeWidth="1.5"
        strokeDasharray={status === 'backlog' ? '2 2.2' : undefined}
      />
      {status === 'in_progress' && <path d="M7 7V3a4 4 0 0 1 0 8z" fill="currentColor" />}
      {status === 'in_review' && <path d="M7 7V3a4 4 0 1 1-4 4z" fill="currentColor" />}
      {status === 'done' && (
        <path d="M4.6 7.2 6.3 8.9 9.5 5.4" fill="none" stroke="var(--slate-0)" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
      )}
      {status === 'canceled' && <path d="M4.8 4.8 9.2 9.2" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />}
    </svg>
  );
}

export function PriorityMark({ priority }: { priority: Priority }) {
  if (priority === 'none') return <span className="prio" role="img" aria-label="No priority" />;
  if (priority === 'urgent')
    return (
      <span className="prio urgent" role="img" aria-label="Urgent" title="Urgent">
        !
      </span>
    );
  const bars = { high: 3, medium: 2, low: 1 }[priority];
  return (
    <svg className="prio" viewBox="0 0 12 12" width="12" height="12" role="img" aria-label={PRIORITY_NAME[priority]}>
      {[0, 1, 2].map((i) => (
        <rect key={i} x={1 + i * 4} y={8 - i * 3} width="2.5" height={3 + i * 3} rx="0.6" fill="currentColor" opacity={i < bars ? 1 : 0.28} />
      ))}
    </svg>
  );
}

// Descriptions are written by agents, so they are untrusted: DOMPurify strips scripts,
// event handlers and javascript: links, and the daemon's CSP backs it up.
DOMPurify.addHook('afterSanitizeAttributes', (node) => {
  if (node.tagName === 'A') {
    node.setAttribute('target', '_blank');
    node.setAttribute('rel', 'noopener noreferrer');
  }
});

export function Markdown({ text }: { text: string }) {
  const html = DOMPurify.sanitize(marked.parse(text, { async: false, gfm: true, breaks: true }));
  return <div className="markdown" dangerouslySetInnerHTML={{ __html: html }} />;
}

const dayFormat = new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' });

export const day = (iso: string) => dayFormat.format(new Date(iso));

export function ago(iso: string): string {
  const seconds = (Date.parse(iso) - Date.now()) / 1000;
  const units = [
    ['year', 31_536_000],
    ['month', 2_592_000],
    ['day', 86_400],
    ['hour', 3_600],
    ['minute', 60],
  ] as const;
  for (const [unit, size] of units) {
    if (Math.abs(seconds) >= size) return relative.format(Math.round(seconds / size), unit);
  }
  return 'just now';
}
