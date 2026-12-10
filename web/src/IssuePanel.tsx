import { useEffect, useState } from 'react';
import { api, ApiError, type Detail, type OrcaState, type Patch, type Priority, type Project, type Status, type Summary } from './api';
import {
  ago,
  day,
  href,
  Link,
  Markdown,
  PRIORITIES,
  PRIORITY_NAME,
  projectColor,
  Spot,
  STATUSES,
  STATUS_NAME,
  StatusIcon,
} from './ui';

/** The docked panel for one issue. Every change saves at once; the live feed refreshes it. */
export function IssuePanel({
  id,
  tick,
  projects,
  orca,
  labelColor,
  run,
  report,
  onClose,
}: {
  id: string;
  /** Bumped on every change anywhere, so the panel refetches. */
  tick: number;
  projects: Project[];
  orca: OrcaState | null;
  labelColor: (name: string) => string;
  run: (p: Promise<unknown>) => void;
  report: (e: unknown) => void;
  onClose: () => void;
}) {
  const [issue, setIssue] = useState<Detail | null>(null);
  const [missing, setMissing] = useState(false);

  useEffect(() => {
    let live = true;
    api.issue(id).then(
      (d) => {
        if (!live) return;
        setIssue(d);
        setMissing(false);
      },
      (e) => {
        if (!live) return;
        if (e instanceof ApiError && e.status === 404) setMissing(true);
        else report(e);
      },
    );
    return () => {
      live = false;
    };
  }, [id, tick, report]);

  const close = (
    <button className="btn ghost icon" aria-label="Close issue" title="Close (Esc)" onClick={onClose}>
      ×
    </button>
  );
  if (missing)
    return (
      <aside className="panel" aria-label="Issue">
        <header className="panel-head">
          <span className="grow">{id}</span>
          {close}
        </header>
        <div className="panel-body">
          <p>{id} doesn't exist. It may have been deleted.</p>
        </div>
      </aside>
    );
  if (issue?.id !== id) return <aside className="panel" aria-label="Issue" aria-busy="true" />;

  const save = (p: Patch) => run(api.updateIssue(id, p));
  const done = issue.children.filter((c) => c.status === 'done').length;

  return (
    <aside className="panel" aria-label={`Issue ${issue.id}`}>
      <header className="panel-head">
        <span className="id">{issue.id}</span>
        {issue.parent && (
          <span>
            in <Link href={href({ issue: issue.parent })}>{issue.parent}</Link>
          </span>
        )}
        <span className="grow" />
        <DeleteButton key={issue.id} onDelete={() => run(api.deleteIssue(id).then(onClose))} />
        {close}
      </header>

      <div className="panel-body">
        <textarea
          key={`${issue.id}:${issue.title}`}
          className="title-input"
          aria-label="Title"
          rows={1}
          defaultValue={issue.title}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              e.currentTarget.blur();
            } else if (e.key === 'Escape') {
              e.currentTarget.value = issue.title;
              e.currentTarget.blur();
            }
          }}
          onBlur={(e) => {
            const title = e.currentTarget.value.replace(/\s+/g, ' ').trim();
            if (title && title !== issue.title) save({ title });
            else e.currentTarget.value = issue.title;
          }}
        />

        <Description key={issue.id} text={issue.description} onSave={(description) => save({ description })} />

        <dl className="props">
          <dt>Status</dt>
          <dd>
            <StatusIcon status={issue.status} />
            <select className="field" aria-label="Status" value={issue.status} onChange={(e) => save({ status: e.target.value as Status })}>
              {STATUSES.map((s) => (
                <option key={s} value={s}>
                  {STATUS_NAME[s]}
                </option>
              ))}
            </select>
          </dd>
          <dt>Priority</dt>
          <dd>
            <select
              className="field"
              aria-label="Priority"
              value={issue.priority}
              onChange={(e) => save({ priority: e.target.value as Priority })}
            >
              {PRIORITIES.map((p) => (
                <option key={p} value={p}>
                  {PRIORITY_NAME[p]}
                </option>
              ))}
            </select>
          </dd>
          <dt>Assignee</dt>
          <dd>
            <Spot actor={issue.assignee} big />
            <input
              key={`${issue.id}:${issue.assignee}`}
              className="field"
              aria-label="Assignee"
              list="actors"
              placeholder="Unassigned"
              defaultValue={issue.assignee ?? ''}
              onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
              onBlur={(e) => {
                const who = e.currentTarget.value.trim();
                if (who !== (issue.assignee ?? '')) save({ assignee: who || 'none' });
              }}
            />
          </dd>
          <dt>Projects</dt>
          <dd>
            {issue.projects.map((k) => (
              <Chip
                key={k}
                name={k}
                color={projectColor(k, projects.find((p) => p.key === k)?.color)}
                onRemove={() => save({ remove_projects: [k] })}
              />
            ))}
            {projects.some((p) => !issue.projects.includes(p.key)) && (
              <select className="field" aria-label="Add to project" value="" onChange={(e) => save({ add_projects: [e.target.value] })}>
                <option value="">Add…</option>
                {projects
                  .filter((p) => !issue.projects.includes(p.key))
                  .map((p) => (
                    <option key={p.key} value={p.key}>
                      {p.name}
                    </option>
                  ))}
              </select>
            )}
          </dd>
          <dt>Labels</dt>
          <dd>
            {issue.labels.map((l) => (
              <Chip key={l} name={l} color={labelColor(l)} onRemove={() => save({ remove_labels: [l] })} />
            ))}
            <AddInput label="Add label" list="labels" onAdd={(l) => save({ add_labels: [l] })} />
          </dd>
          <dt>Parent</dt>
          <dd>
            {issue.parent ? (
              <span className="chip">
                <Link href={href({ issue: issue.parent })}>{issue.parent}</Link>
                <button aria-label="Remove parent" onClick={() => save({ parent: 'none' })}>
                  ×
                </button>
              </span>
            ) : (
              <AddInput label="Set parent" placeholder="Issue id" list="issue-ids" onAdd={(parent) => save({ parent })} />
            )}
          </dd>
        </dl>

        <section className="section" aria-label="Sub-issues">
          <h3>
            Sub-issues
            {issue.children.length > 0 && (
              <span className="count">
                {done} of {issue.children.length} done
              </span>
            )}
          </h3>
          {issue.children.map((c) => (
            <IssueRow key={c.id} issue={c} />
          ))}
          <AddInput
            label="Add sub-issue"
            placeholder="Sub-issue title, then Enter"
            onAdd={(title) => run(api.createIssue({ title, parent: issue.id }))}
          />
        </section>

        <section className="section" aria-label="Blocked by">
          <h3>Blocked by</h3>
          {issue.blocked_by.map((b) => (
            <IssueRow key={b.id} issue={b} remove={{ label: `Stop ${b.id} blocking this`, run: () => run(api.unblock(id, b.id)) }} />
          ))}
          <AddInput label="Add blocker" placeholder="Blocking issue id, then Enter" list="issue-ids" onAdd={(by) => run(api.block(id, by))} />
        </section>

        {issue.blocking.length > 0 && (
          <section className="section" aria-label="Blocking">
            <h3>Blocking</h3>
            {issue.blocking.map((b) => (
              <IssueRow key={b.id} issue={b} />
            ))}
          </section>
        )}

        <OrcaSection issue={issue} projects={projects} orca={orca} run={run} />

        <p className="meta">
          Created by {issue.created_by ?? 'someone'} on {day(issue.created_at)}. Updated {ago(issue.updated_at)}.
        </p>
      </div>
    </aside>
  );
}

const ORCA_STATUS: Record<string, string> = {
  todo: 'Todo',
  'in-progress': 'In progress',
  'in-review': 'In review',
  completed: 'Completed',
};

/** Worktrees working on the issue, and Start in Orca. Hidden when Orca isn't part of the picture. */
function OrcaSection({
  issue,
  projects,
  orca,
  run,
}: {
  issue: Detail;
  projects: Project[];
  orca: OrcaState | null;
  run: (p: Promise<unknown>) => void;
}) {
  const live = issue.worktrees.filter((w) => !w.archived);
  const fromOrca = projects.filter((p) => !p.id.startsWith('local:'));
  const startable = issue.projects.some((k) => fromOrca.some((p) => p.key === k) && !live.some((w) => w.project === k));
  const failure = orca?.failure?.startsWith(`${issue.id}:`) ? orca.failure.slice(issue.id.length + 1).trim() : null;
  if (!issue.worktrees.length && !fromOrca.length) return null;

  return (
    <section className="section" aria-label="Orca">
      <h3>Orca</h3>
      {issue.worktrees.map((w) => (
        <div className="issue-row" key={w.worktree}>
          <span className="swatch" style={{ background: projectColor(w.project, projects.find((p) => p.key === w.project)?.color) }} />
          <span className="id">{w.project}</span>
          <span className="title">
            {w.archived ? 'Archived' : (ORCA_STATUS[w.status ?? ''] ?? w.status ?? 'Starting')}
            {w.pr ? `, PR #${w.pr}` : ''}
          </span>
          {!w.archived && (
            <button className="btn ghost" disabled={!orca?.connected} onClick={() => run(api.activate(w.worktree))}>
              Open in Orca
            </button>
          )}
        </div>
      ))}
      {startable ? (
        <Start key={live.length} id={issue.id} orca={orca} failure={failure} run={run} />
      ) : (
        !issue.worktrees.length && <p className="meta">Add this issue to an Orca project to start it in Orca.</p>
      )}
    </section>
  );
}

function Start({
  id,
  orca,
  failure,
  run,
}: {
  id: string;
  orca: OrcaState | null;
  failure: string | null;
  run: (p: Promise<unknown>) => void;
}) {
  const [starting, setStarting] = useState(false);
  if (!orca?.connected) return <p className="meta">{orca?.problem ?? 'Checking Orca…'}</p>;
  const waiting = starting && !failure;
  return (
    <form
      className="start"
      onSubmit={(e) => {
        e.preventDefault();
        const agent = String(new FormData(e.currentTarget).get('agent') ?? '') || undefined;
        setStarting(true);
        run(
          api.start(id, agent).catch((err) => {
            setStarting(false);
            throw err;
          }),
        );
      }}
    >
      {orca.agents.length > 0 && (
        <select name="agent" className="field" aria-label="Agent" defaultValue={orca.agents.find((a) => a.default)?.id}>
          {orca.agents.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name}
            </option>
          ))}
        </select>
      )}
      <button className="btn primary" disabled={waiting}>
        {waiting ? 'Starting in Orca…' : 'Start in Orca'}
      </button>
      {failure && (
        <p className="meta failure" role="alert">
          {failure}
        </p>
      )}
    </form>
  );
}

function Description({ text, onSave }: { text: string; onSave: (text: string) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  if (draft === null)
    return (
      <div className="description">
        {text && <Markdown text={text} />}
        <button className="btn ghost" onClick={() => setDraft(text)}>
          {text ? 'Edit description' : 'Add a description'}
        </button>
      </div>
    );
  const commit = () => {
    if (draft !== text) onSave(draft);
    setDraft(null);
  };
  return (
    <div className="description">
      <textarea
        aria-label="Description"
        placeholder="Markdown works here"
        value={draft}
        autoFocus
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) commit();
          if (e.key === 'Escape') setDraft(null);
        }}
      />
      <div className="actions">
        <button className="btn ghost" onClick={() => setDraft(null)}>
          Cancel
        </button>
        <button className="btn primary" onClick={commit} title="Save (⌘Enter)">
          Save description
        </button>
      </div>
    </div>
  );
}

function DeleteButton({ onDelete }: { onDelete: () => void }) {
  const [sure, setSure] = useState(false);
  return sure ? (
    <button className="btn danger" autoFocus onClick={onDelete} onBlur={() => setSure(false)}>
      Delete for good
    </button>
  ) : (
    <button className="btn ghost" onClick={() => setSure(true)}>
      Delete
    </button>
  );
}

function Chip({ name, color, onRemove }: { name: string; color: string; onRemove: () => void }) {
  return (
    <span className="chip">
      <span className="swatch" style={{ background: color }} />
      {name}
      <button aria-label={`Remove ${name}`} onClick={onRemove}>
        ×
      </button>
    </span>
  );
}

function IssueRow({ issue, remove }: { issue: Summary; remove?: { label: string; run: () => void } }) {
  return (
    <div className="issue-row">
      <StatusIcon status={issue.status} />
      <Link href={href({ issue: issue.id })} className="id">
        {issue.id}
      </Link>
      <span className="title">{issue.title}</span>
      <Spot actor={issue.assignee} />
      {remove && (
        <button className="btn ghost icon" aria-label={remove.label} onClick={remove.run}>
          ×
        </button>
      )}
    </div>
  );
}

/** One input; Enter adds and clears it. */
function AddInput({ label, placeholder, list, onAdd }: { label: string; placeholder?: string; list?: string; onAdd: (v: string) => void }) {
  return (
    <form
      className="grow"
      onSubmit={(e) => {
        e.preventDefault();
        const input = e.currentTarget.elements[0] as HTMLInputElement;
        const value = input.value.trim();
        if (value) onAdd(value);
        input.value = '';
      }}
    >
      <input className="field" aria-label={label} placeholder={placeholder ?? `${label}…`} list={list} />
    </form>
  );
}
