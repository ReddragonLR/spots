import { type ReactNode, type RefObject, useCallback, useEffect, useRef, useState } from 'react';
import { api, type Filter, type Label, ME, type OrcaState, type Patch, type Project, type Status, type Summary, type View } from './api';
import { Board, List } from './Board';
import { IssuePanel } from './IssuePanel';
import { type Command, Palette } from './Palette';
import {
  actorName,
  go,
  href,
  Link,
  PRIORITIES,
  PRIORITY_NAME,
  PriorityMark,
  projectColor,
  Spot,
  STATUSES,
  STATUS_NAME,
  StatusIcon,
  useUrl,
} from './ui';

type State = 'loading' | 'offline' | 'signed-out' | 'ready';

export function App() {
  const [state, setState] = useState<State>('loading');
  useEffect(() => {
    api.session().then(
      (ok) => setState(ok ? 'ready' : 'signed-out'),
      () => setState('offline'),
    );
  }, []);

  if (state === 'loading') return null;
  if (state === 'offline')
    return (
      <div className="center">
        <p role="alert">
          Can't reach the Spots daemon. Is <code>spots serve</code> running?
        </p>
      </div>
    );
  if (state === 'signed-out') return <SignIn />;
  return <Shell />;
}

function SignIn() {
  const failed = new URLSearchParams(location.search).get('auth') === 'failed';
  return (
    <div className="center">
      <form className="signin" method="post" action="/auth">
        <h1>
          <span className="dot" aria-hidden="true" /> Spots
        </h1>
        <label htmlFor="token">Access token</label>
        <input id="token" name="token" type="password" autoComplete="current-password" required autoFocus />
        {failed && <p role="alert">That token was not accepted.</p>}
        <button>Sign in</button>
        <p className="hint muted">
          Or run <code>spots open</code> to sign in automatically.
        </p>
      </form>
    </div>
  );
}

// ---------------------------------------------------------------- the board shell

interface Meta {
  projects: Project[];
  labels: Label[];
  views: View[];
  /** Every open issue, for counts, people, pickers and quick open. */
  active: Summary[];
  orca: OrcaState;
}
type Route = { kind: 'all' } | { kind: 'project'; key: string } | { kind: 'view'; name: string };
type Mode = 'k' | 's' | 'p' | 'a' | 'l';

/** Filters that live in the query string, e.g. `/p/SHO?assignee=claude&q=checkout`. */
const URL_FILTERS = ['status', 'assignee', 'label', 'priority', 'q'] as const;
const BOARD_COLUMNS = STATUSES.filter((s) => s !== 'canceled');
const CROSS = 'SPOT';
const clearFilters = () => href(Object.fromEntries(URL_FILTERS.map((k) => [k, null])));

/** What a card shows; a change means someone touched it. */
const sig = (i: Summary) => JSON.stringify([i.title, i.status, i.priority, i.assignee, i.labels, i.projects, i.parent, i.blocked]);

function routeOf(path: string): Route {
  const [, kind, rest] = path.split('/');
  if (kind === 'p' && rest) return { kind: 'project', key: decodeURIComponent(rest).toUpperCase() };
  if (kind === 'v' && rest) return { kind: 'view', name: decodeURIComponent(rest) };
  return { kind: 'all' };
}

function Shell() {
  const url = useUrl();
  const params = url.searchParams;
  const route = routeOf(url.pathname);
  const openId = params.get('issue');
  const layout = params.get('layout') === 'list' ? 'list' : 'board';

  const [tick, setTick] = useState(0);
  const [meta, setMeta] = useState<Meta | null>(null);
  const [issues, setIssues] = useState<Summary[] | null>(null);
  const [fresh, setFresh] = useState(new Map<string, number>());
  const [error, setError] = useState<string | null>(null);
  const [palette, setPalette] = useState<{ mode: Mode; target: string | null } | null>(null);
  const [creating, setCreating] = useState<{ status?: Status } | null>(null);
  const search = useRef<HTMLInputElement>(null);
  /** The issues on screen and the filter they came from, to spot what changed between fetches. */
  const shown = useRef({ key: '', issues: [] as Summary[], fetches: 0 });
  /** A card whose status changed from the keyboard: it remounts in another column, so focus follows it. */
  const refocus = useRef<string | null>(null);

  const report = useCallback((e: unknown) => setError(e instanceof Error ? e.message : String(e)), []);
  /** Runs a write; on failure says why and refetches, undoing any optimistic change. */
  const run = useCallback(
    (p: Promise<unknown>) => {
      p.catch((e) => {
        report(e);
        setTick((t) => t + 1);
      });
    },
    [report],
  );

  useEffect(() => api.subscribe(() => setTick((t) => t + 1)), []);
  useEffect(() => {
    if (!error) return;
    const t = setTimeout(() => setError(null), 6000);
    return () => clearTimeout(t);
  }, [error]);

  useEffect(() => {
    let live = true;
    Promise.all([api.projects(), api.labels(), api.views(), api.issues({}), api.orca()]).then(
      ([projects, labels, views, active, orca]) => {
        if (live) setMeta({ projects, labels, views, active, orca });
      },
      report,
    );
    return () => {
      live = false;
    };
  }, [tick, report]);

  // The filter on screen: a saved view, then the project, then the query string.
  const view = route.kind === 'view' ? meta?.views.find((v) => v.name === route.name) : undefined;
  const fromUrl: Filter = Object.fromEntries(URL_FILTERS.flatMap((k) => (params.get(k) ? [[k, params.get(k)!]] : [])));
  const filter: Filter = { ...view?.filter, ...(route.kind === 'project' && { project: route.key }), ...fromUrl };
  const waiting = route.kind === 'view' && !view;
  const key = JSON.stringify(filter);

  useEffect(() => {
    if (waiting) return;
    let live = true;
    // The board shows done work too, unless the filter asks for particular statuses.
    api.issues({ ...filter, status: filter.status ?? 'all' }).then((list) => {
      if (!live) return;
      const s = shown.current;
      const before = s.key === key ? new Map(s.issues.map((i) => [i.id, sig(i)])) : null;
      const n = s.fetches + 1;
      setFresh(new Map(before ? list.filter((i) => before.get(i.id) !== sig(i)).map((i) => [i.id, n]) : []));
      shown.current = { key, issues: list, fetches: n };
      setIssues(list);
    }, report);
    return () => {
      live = false;
    };
    // `key` stands in for `filter`, which is a new object on every render.
  }, [key, tick, waiting, report]);

  useEffect(() => {
    const id = refocus.current;
    if (!id || document.activeElement !== document.body) return;
    document.querySelector<HTMLElement>(`[data-card="${CSS.escape(id)}"]`)?.focus();
    refocus.current = null;
  }, [issues]);

  /** Drag and drop: show the move at once, then save it. */
  const move = (id: string, status: Status, index: number) => {
    const list = shown.current.issues;
    const moving = list.find((i) => i.id === id);
    if (!moving) return;
    const rest = list.filter((i) => i.id !== id);
    const column = rest.filter((i) => i.status === status);
    if (status === moving.status && index === list.filter((i) => i.status === status).indexOf(moving)) return;
    const before = column[index];
    const after = column[index - 1];
    const at = before ? rest.indexOf(before) : after ? rest.indexOf(after) + 1 : rest.length;
    const next = [...rest.slice(0, at), { ...moving, status }, ...rest.slice(at)];
    shown.current = { ...shown.current, issues: next };
    setIssues(next);
    run(api.updateIssue(id, { ...(status !== moving.status && { status }), after: after?.id, before: before?.id }));
  };

  // Keyboard: C new, / search, J/K move, Enter open (links), Esc close, S/P/A/L pickers, ⌘K palette.
  useEffect(() => {
    const target = () => document.activeElement?.closest<HTMLElement>('[data-card]')?.dataset.card ?? openId;
    const onKey = (e: KeyboardEvent) => {
      const dialogOpen = document.querySelector('dialog[open]');
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        if (!dialogOpen) setPalette({ mode: 'k', target: target() });
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey || e.defaultPrevented || dialogOpen) return;
      if ((e.target as HTMLElement).closest('input, textarea, select, [contenteditable]')) return;
      const cards = [...document.querySelectorAll<HTMLElement>('[data-card]')];
      const at = cards.indexOf(document.activeElement as HTMLElement);
      switch (e.key) {
        case 'c':
          setCreating({});
          break;
        case '/':
          search.current?.focus();
          break;
        case 'j':
          (cards[at + 1] ?? cards[0])?.focus();
          break;
        case 'k':
          (at > 0 ? cards[at - 1] : cards.at(-1))?.focus();
          break;
        case 'Escape':
          if (!openId) return;
          go(href({ issue: null }));
          break;
        case 's':
        case 'p':
        case 'a':
        case 'l': {
          const t = target();
          if (!t) return;
          setPalette({ mode: e.key, target: t });
          break;
        }
        default:
          return;
      }
      e.preventDefault();
    };
    addEventListener('keydown', onKey);
    return () => removeEventListener('keydown', onKey);
  }, [openId]);

  const everything = new Map([...(meta?.active ?? []), ...(issues ?? [])].map((i) => [i.id, i]));
  const actors = [...new Set([ME, ...[...everything.values()].flatMap((i) => (i.assignee ? [i.assignee] : []))])];
  const labelColors = new Map(meta?.labels.map((l) => [l.name.toLowerCase(), l.color]));
  const labelColor = (name: string) => labelColors.get(name.toLowerCase()) ?? 'var(--chalk-3)';

  const assignee = route.kind === 'all' ? params.get('assignee') : null;
  const title =
    route.kind === 'project'
      ? route.key === CROSS
        ? 'Cross-project'
        : (meta?.projects.find((p) => p.key === route.key)?.name ?? route.key)
      : route.kind === 'view'
        ? route.name
        : assignee === ME
          ? 'My issues'
          : assignee === 'none'
            ? 'Unassigned'
            : (assignee ?? 'All issues');
  useEffect(() => {
    document.title = `${title} | Spots`;
  }, [title]);

  const columns = filter.status && filter.status !== 'all' ? (filter.status.split(',').map((s) => s.trim()) as Status[]) : BOARD_COLUMNS;
  const filtered = route.kind !== 'all' || Object.keys(fromUrl).length > 0;
  const boardProps = { issues: issues ?? [], columns, openId, fresh, labelColor };

  let content: ReactNode = null;
  if (route.kind === 'view' && meta && !view)
    content = (
      <div className="empty-state">
        <h2>No view called “{route.name}”</h2>
        <p>It may have been deleted.</p>
        <Link className="btn" href="/">
          Show all issues
        </Link>
      </div>
    );
  else if (!issues || waiting) content = null;
  else if (!issues.length && !filtered)
    content = (
      <div className="empty-state">
        <h2>No issues yet</h2>
        <p>
          Press C to create one, or run <code>spots issue create "Title"</code>. Agents pick up todo issues with{' '}
          <code>spots next --claim</code>.
        </p>
        <button className="btn primary" onClick={() => setCreating({})}>
          New issue
        </button>
      </div>
    );
  else if (!issues.length && route.kind !== 'project')
    content = (
      <div className="empty-state">
        <h2>No issues match</h2>
        <p>Nothing fits these filters right now.</p>
        {Object.keys(fromUrl).length > 0 && (
          <Link className="btn" href={clearFilters()}>
            Clear filters
          </Link>
        )}
      </div>
    );
  else if (layout === 'list') content = <List {...boardProps} />;
  else content = <Board {...boardProps} onMove={move} onCreate={(status) => setCreating({ status })} />;

  return (
    <div className={openId ? 'shell with-panel' : 'shell'}>
      <Sidebar meta={meta} onPalette={() => setPalette({ mode: 'k', target: openId })} />
      <main className="main">
        <header className="top">
          <h1>
            {assignee && assignee !== 'none' && <Spot actor={assignee} big />}
            {title}
          </h1>
          <div className="actions">
            <div className="seg" role="group" aria-label="Layout">
              <button aria-pressed={layout === 'board'} onClick={() => go(href({ layout: null }))}>
                Board
              </button>
              <button aria-pressed={layout === 'list'} onClick={() => go(href({ layout: 'list' }))}>
                List
              </button>
            </div>
            <button className="btn primary" onClick={() => setCreating({})} title="New issue (C)">
              New issue
            </button>
          </div>
        </header>
        <Filters
          key={url.pathname}
          filter={filter}
          dirty={Object.keys(fromUrl).length > 0}
          route={route}
          canDelete={!!view}
          actors={actors}
          labels={meta?.labels ?? []}
          search={search}
          run={run}
        />
        {content}
      </main>
      {openId && (
        <IssuePanel
          id={openId}
          tick={tick}
          projects={meta?.projects ?? []}
          orca={meta?.orca ?? null}
          labelColor={labelColor}
          run={run}
          report={report}
          onClose={() => go(href({ issue: null }))}
        />
      )}

      <datalist id="actors">
        {actors.map((a) => (
          <option key={a} value={a} />
        ))}
      </datalist>
      <datalist id="labels">
        {meta?.labels.map((l) => (
          <option key={l.name} value={l.name} />
        ))}
      </datalist>
      <datalist id="issue-ids">
        {[...everything.values()].map((i) => (
          <option key={i.id} value={i.id}>
            {i.title}
          </option>
        ))}
      </datalist>

      {palette && (
        <Palette
          {...paletteFor(palette.mode, palette.target, {
            everything,
            actors,
            meta,
            layout,
            run,
            moving: (id) => (refocus.current = id),
            open: (mode, target) => setPalette({ mode, target }),
            create: () => setCreating({}),
          })}
          onClose={() => setPalette(null)}
        />
      )}
      {creating && (
        <NewIssue
          status={creating.status}
          project={route.kind === 'project' && route.key !== CROSS ? route.key : ''}
          projects={meta?.projects ?? []}
          run={run}
          onClose={() => setCreating(null)}
        />
      )}
      {error && (
        <div className="toast" role="alert">
          <span>{error}</span>
          <button className="btn ghost" onClick={() => setError(null)}>
            Dismiss
          </button>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- palette contents

function paletteFor(
  mode: Mode,
  id: string | null,
  ctx: {
    everything: Map<string, Summary>;
    actors: string[];
    meta: Meta | null;
    layout: 'board' | 'list';
    run: (p: Promise<unknown>) => void;
    moving: (id: string) => void;
    open: (mode: Mode, target: string | null) => void;
    create: () => void;
  },
): { placeholder: string; items: Command[]; create?: (text: string) => Command | null } {
  const issue = id ? ctx.everything.get(id) : undefined;
  const save = (p: Patch) => id && ctx.run(api.updateIssue(id, p));
  const current = (yes: boolean | undefined) => (yes ? 'Current' : undefined);
  const labels = ctx.meta?.labels ?? [];

  if (id && mode === 's')
    return {
      placeholder: `Change status of ${id}`,
      items: STATUSES.map((s) => ({
        label: STATUS_NAME[s],
        icon: <StatusIcon status={s} />,
        hint: current(issue?.status === s),
        run: () => {
          ctx.moving(id);
          save({ status: s });
        },
      })),
    };
  if (id && mode === 'p')
    return {
      placeholder: `Change priority of ${id}`,
      items: PRIORITIES.map((p) => ({
        label: PRIORITY_NAME[p],
        icon: <PriorityMark priority={p} />,
        hint: current(issue?.priority === p),
        run: () => save({ priority: p }),
      })),
    };
  if (id && mode === 'a')
    return {
      placeholder: `Assign ${id} to`,
      items: [
        ...ctx.actors.map((a) => ({
          label: actorName(a),
          icon: <Spot actor={a} />,
          hint: current(issue?.assignee === a),
          run: () => save({ assignee: a }),
        })),
        { label: 'Unassign', icon: <Spot actor={null} />, run: () => save({ assignee: 'none' }) },
      ],
      create: (text) =>
        ctx.actors.includes(text) ? null : { label: `Assign to “${text}”`, icon: <Spot actor={text} />, run: () => save({ assignee: text }) },
    };
  if (id && mode === 'l')
    return {
      placeholder: `Add or remove labels on ${id}`,
      items: labels.map((l) => {
        const on = issue?.labels.some((x) => x.toLowerCase() === l.name.toLowerCase());
        return {
          label: l.name,
          icon: <span className="swatch" style={{ background: l.color }} />,
          hint: on ? 'Remove' : 'Add',
          run: () => save(on ? { remove_labels: [l.name] } : { add_labels: [l.name] }),
        };
      }),
      create: (text) =>
        labels.some((l) => l.name.toLowerCase() === text.toLowerCase())
          ? null
          : { label: `Create label “${text}”`, run: () => save({ add_labels: [text] }) },
    };

  const picker = (m: Mode, label: string, hint: string): Command => ({ label, hint, keep: true, run: () => ctx.open(m, id) });
  return {
    placeholder: 'Type a command or an issue',
    items: [
      { label: 'New issue', hint: 'C', run: ctx.create },
      ...(id
        ? [
            picker('s', `Change status of ${id}`, 'S'),
            picker('p', `Change priority of ${id}`, 'P'),
            picker('a', `Assign ${id}`, 'A'),
            picker('l', `Labels on ${id}`, 'L'),
          ]
        : []),
      ctx.layout === 'list'
        ? { label: 'Show as board', run: () => go(href({ layout: null })) }
        : { label: 'Show as list', run: () => go(href({ layout: 'list' })) },
      { label: 'Go to all issues', run: () => go('/') },
      { label: 'Go to my issues', run: () => go(`/?assignee=${ME}`) },
      ...(ctx.meta?.projects ?? []).map((p) => ({
        label: `Go to ${p.name}`,
        icon: <span className="swatch" style={{ background: projectColor(p.key, p.color) }} />,
        hint: p.key,
        run: () => go(`/p/${p.key}`),
      })),
      ...(ctx.meta?.views ?? []).map((v) => ({ label: `Go to view ${v.name}`, run: () => go(`/v/${encodeURIComponent(v.name)}`) })),
      ...[...ctx.everything.values()].map((i) => ({
        label: `${i.id} ${i.title}`,
        icon: <StatusIcon status={i.status} />,
        run: () => go(href({ issue: i.id })),
      })),
    ],
  };
}

// ---------------------------------------------------------------- sidebar, filters, new issue

function Sidebar({ meta, onPalette }: { meta: Meta | null; onPalette: () => void }) {
  const here = href({ issue: null, layout: null });
  const counts = new Map<string, number>();
  for (const i of meta?.active ?? []) if (i.assignee) counts.set(i.assignee, (counts.get(i.assignee) ?? 0) + 1);
  const people = [...counts].sort(([a, x], [b, y]) => (a === ME ? -1 : b === ME ? 1 : y - x || a.localeCompare(b)));
  const cross = meta?.active.filter((i) => i.id.startsWith(`${CROSS}-`)).length ?? 0;
  const person = (a: string) => `/?${new URLSearchParams({ assignee: a })}`;
  const nav = (to: string, body: ReactNode, count?: number) => (
    <Link key={to} href={to} className="nav-link" aria-current={here === to ? 'page' : undefined}>
      {body}
      {count !== undefined && <span className="count">{count}</span>}
    </Link>
  );

  return (
    <nav className="sidebar" aria-label="Main">
      <div className="brand">
        <span className="dot" aria-hidden="true" />
        Spots
        <button className="btn ghost" onClick={onPalette} aria-label="Command palette" title="Command palette (⌘K)">
          ⌘K
        </button>
      </div>
      {nav('/', <span className="name">All issues</span>, meta?.active.length)}
      {nav(person(ME), <span className="name">My issues</span>, counts.get(ME) ?? 0)}
      <section>
        <h2>Projects</h2>
        {meta?.projects.map((p) =>
          nav(
            `/p/${p.key}`,
            <>
              <span className="swatch" style={{ background: projectColor(p.key, p.color) }} />
              <span className="name">{p.name}</span>
            </>,
            p.open,
          ),
        )}
        {cross > 0 &&
          nav(
            `/p/${CROSS}`,
            <>
              <span className="swatch" style={{ background: 'var(--chalk-3)' }} />
              <span className="name">Cross-project</span>
            </>,
            cross,
          )}
        {meta && !meta.projects.length && (
          <p>
            No projects yet. Add one with <code>spots project create</code>.
          </p>
        )}
      </section>
      <section>
        <h2>Views</h2>
        {meta?.views.map((v) => nav(`/v/${encodeURIComponent(v.name)}`, <span className="name">{v.name}</span>))}
        {meta && !meta.views.length && <p>Filter the board, then save it as a view.</p>}
      </section>
      <section>
        <h2>People and agents</h2>
        {people.map(([a, n]) =>
          nav(
            person(a),
            <>
              <span aria-hidden="true" style={{ display: 'contents' }}>
                <Spot actor={a} />
              </span>
              <span className="name">{actorName(a)}</span>
            </>,
            n,
          ),
        )}
        {meta && !people.length && <p>Nobody is holding an open issue.</p>}
      </section>
      {meta && (
        <p className={meta.orca.connected ? 'orca-state on' : 'orca-state'} title={meta.orca.problem ?? undefined}>
          {meta.orca.connected ? 'Orca connected' : 'Orca not connected'}
        </p>
      )}
    </nav>
  );
}

function Filters({
  filter,
  dirty,
  route,
  canDelete,
  actors,
  labels,
  search,
  run,
}: {
  filter: Filter;
  dirty: boolean;
  route: Route;
  canDelete: boolean;
  actors: string[];
  labels: Label[];
  search: RefObject<HTMLInputElement | null>;
  run: (p: Promise<unknown>) => void;
}) {
  const [naming, setNaming] = useState(false);
  const set = (k: keyof Filter, v: string, replace = false) => go(href({ [k]: v || null }), replace);
  const people = [...new Set([...actors, ...(filter.assignee && filter.assignee !== 'none' ? [filter.assignee] : [])])];

  return (
    <div className="filters" role="search">
      <input
        ref={search}
        className="field search"
        type="search"
        aria-label="Search issues"
        placeholder="Search (/)"
        value={filter.q ?? ''}
        onChange={(e) => set('q', e.target.value, true)}
        onKeyDown={(e) => e.key === 'Escape' && e.currentTarget.blur()}
      />
      <select className="field" aria-label="Assignee" value={filter.assignee ?? ''} onChange={(e) => set('assignee', e.target.value)}>
        <option value="">Anyone</option>
        <option value="none">Unassigned</option>
        {people.map((a) => (
          <option key={a} value={a}>
            {actorName(a)}
          </option>
        ))}
      </select>
      <select className="field" aria-label="Label" value={filter.label ?? ''} onChange={(e) => set('label', e.target.value)}>
        <option value="">Any label</option>
        {labels.map((l) => (
          <option key={l.name} value={l.name}>
            {l.name}
          </option>
        ))}
      </select>
      <select className="field" aria-label="Priority" value={filter.priority ?? ''} onChange={(e) => set('priority', e.target.value)}>
        <option value="">Any priority</option>
        {PRIORITIES.map((p) => (
          <option key={p} value={p}>
            {PRIORITY_NAME[p]}
          </option>
        ))}
      </select>
      {dirty && (
        <Link className="btn ghost" href={clearFilters()}>
          Clear filters
        </Link>
      )}
      <span className="grow" />
      {naming ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const name = String(new FormData(e.currentTarget).get('name') ?? '').trim();
            if (!name) return;
            run(api.saveView(name, filter).then(() => go(`/v/${encodeURIComponent(name)}`)));
            setNaming(false);
          }}
        >
          <input
            name="name"
            className="field"
            aria-label="View name"
            placeholder="View name"
            defaultValue={route.kind === 'view' ? route.name : ''}
            autoFocus
            onKeyDown={(e) => e.key === 'Escape' && setNaming(false)}
          />
          <button className="btn">Save view</button>
        </form>
      ) : (
        <button className="btn ghost" onClick={() => setNaming(true)}>
          {route.kind === 'view' ? 'Update view' : 'Save as view'}
        </button>
      )}
      {route.kind === 'view' && canDelete && (
        <button className="btn ghost" onClick={() => run(api.deleteView(route.name).then(() => go('/')))}>
          Delete view
        </button>
      )}
    </div>
  );
}

function NewIssue({
  status,
  project,
  projects,
  run,
  onClose,
}: {
  status?: Status;
  project: string;
  projects: Project[];
  run: (p: Promise<unknown>) => void;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);

  return (
    <dialog ref={dialog} className="new-issue" aria-labelledby="new-issue-title" onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          const f = new FormData(e.currentTarget);
          const s = (k: string) => String(f.get(k) ?? '').trim();
          run(
            api.createIssue({
              title: s('title'),
              description: s('description'),
              status: s('status') as Status,
              priority: s('priority') as Summary['priority'],
              projects: s('project') ? [s('project')] : [],
              assignee: s('assignee') || undefined,
            }),
          );
          dialog.current?.close();
        }}
      >
        <h2 id="new-issue-title">New issue</h2>
        <input name="title" className="field title" aria-label="Title" placeholder="Issue title" required autoFocus />
        <textarea name="description" className="field" aria-label="Description" placeholder="Description (markdown works)" />
        <div className="fields">
          <select name="status" className="field" aria-label="Status" defaultValue={status ?? 'todo'}>
            {STATUSES.map((s) => (
              <option key={s} value={s}>
                {STATUS_NAME[s]}
              </option>
            ))}
          </select>
          <select name="priority" className="field" aria-label="Priority" defaultValue="none">
            {PRIORITIES.map((p) => (
              <option key={p} value={p}>
                {PRIORITY_NAME[p]}
              </option>
            ))}
          </select>
          <select name="project" className="field" aria-label="Project" defaultValue={project}>
            <option value="">No project</option>
            {projects.map((p) => (
              <option key={p.key} value={p.key}>
                {p.name}
              </option>
            ))}
          </select>
          <input name="assignee" className="field" aria-label="Assignee" placeholder="Assignee" list="actors" />
        </div>
        <div className="actions">
          <button type="button" className="btn ghost" onClick={() => dialog.current?.close()}>
            Cancel
          </button>
          <button className="btn primary">Create issue</button>
        </div>
      </form>
    </dialog>
  );
}
