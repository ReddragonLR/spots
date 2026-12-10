import { type DragEvent, Fragment, useState } from 'react';
import type { Status, Summary } from './api';
import { href, Link, PriorityMark, Spot, STATUS_NAME, StatusIcon } from './ui';

interface Props {
  issues: Summary[];
  columns: Status[];
  openId: string | null;
  /** Issues someone else just changed, with a counter that restarts the pulse. */
  fresh: Map<string, number>;
  labelColor: (name: string) => string;
}

/** Columns per status. Drag a card to change its status or its place in the column. */
export function Board({
  onMove,
  onCreate,
  ...props
}: Props & {
  /** `index` counts the column's cards without the one being moved. */
  onMove: (id: string, status: Status, index: number) => void;
  onCreate: (status: Status) => void;
}) {
  const { issues, columns } = props;
  const [dragging, setDragging] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ status: Status; index: number } | null>(null);

  // Where the pointer is among the column's other cards: before the first one whose middle is below it.
  const indexAt = (e: DragEvent<HTMLElement>) => {
    const cards = [...e.currentTarget.querySelectorAll<HTMLElement>('[data-card]')].filter(
      (c) => c.dataset.card !== dragging,
    );
    const i = cards.findIndex((c) => {
      const r = c.getBoundingClientRect();
      return e.clientY < r.top + r.height / 2;
    });
    return i === -1 ? cards.length : i;
  };
  const stop = () => {
    setDragging(null);
    setDrop(null);
  };

  return (
    <div className="board">
      {columns.map((status) => {
        const list = issues.filter((i) => i.status === status);
        let k = 0; // index among cards that aren't being dragged
        const line = (at: number) => drop?.status === status && drop.index === at && <div className="drop-line" />;
        return (
          <section
            key={status}
            className={drop?.status === status ? 'column over' : 'column'}
            aria-label={STATUS_NAME[status]}
            onDragOver={(e) => {
              if (!dragging) return;
              e.preventDefault();
              e.dataTransfer.dropEffect = 'move';
              const index = indexAt(e);
              if (drop?.status !== status || drop.index !== index) setDrop({ status, index });
            }}
            onDragLeave={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDrop(null);
            }}
            onDrop={(e) => {
              e.preventDefault();
              if (dragging) onMove(dragging, status, indexAt(e));
              stop();
            }}
          >
            <header className="column-head">
              <StatusIcon status={status} />
              <h2>{STATUS_NAME[status]}</h2>
              <span className="count">{list.length}</span>
              <button className="btn ghost icon" aria-label={`New issue in ${STATUS_NAME[status]}`} onClick={() => onCreate(status)}>
                +
              </button>
            </header>
            {list.map((issue) => (
              <Fragment key={issue.id}>
                {issue.id !== dragging && line(k++)}
                <Card
                  issue={issue}
                  {...props}
                  dragging={issue.id === dragging}
                  onDragStart={() => setDragging(issue.id)}
                  onDragEnd={stop}
                />
              </Fragment>
            ))}
            {line(k)}
          </section>
        );
      })}
    </div>
  );
}

function Card({
  issue,
  openId,
  fresh,
  labelColor,
  dragging,
  onDragStart,
  onDragEnd,
}: Omit<Props, 'issues' | 'columns'> & {
  issue: Summary;
  dragging: boolean;
  onDragStart: () => void;
  onDragEnd: () => void;
}) {
  return (
    <Link
      href={href({ issue: issue.id })}
      className={dragging ? 'card dragging' : 'card'}
      data-card={issue.id}
      aria-current={issue.id === openId || undefined}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.setData('text/plain', issue.id);
        e.dataTransfer.effectAllowed = 'move';
        onDragStart();
      }}
      onDragEnd={onDragEnd}
    >
      <div className="card-top">
        <Spot key={fresh.get(issue.id) ?? 0} actor={issue.assignee} pulse={fresh.has(issue.id)} />
        <span className="id">{issue.id}</span>
        <PriorityMark priority={issue.priority} />
      </div>
      <p className="card-title">{issue.title}</p>
      <Meta issue={issue} labelColor={labelColor} className="card-meta" />
    </Link>
  );
}

function Meta({ issue, labelColor, className }: { issue: Summary; labelColor: (n: string) => string; className: string }) {
  if (!issue.blocked && !issue.labels.length && !issue.parent && !issue.orca) return className === 'row-meta' ? <span /> : null;
  return (
    <div className={className}>
      {issue.blocked && <span className="badge blocked">Blocked</span>}
      {issue.orca === 'live' && <span className="badge">In Orca</span>}
      {issue.orca === 'archived' && <span className="badge muted">Orca archived</span>}
      {issue.pr && <span className="badge">PR #{issue.pr}</span>}
      {issue.parent && <span>Sub-issue of {issue.parent}</span>}
      {issue.labels.map((l) => (
        <span key={l} className="label">
          <span className="swatch" style={{ background: labelColor(l) }} />
          {l}
        </span>
      ))}
    </div>
  );
}

/** Compact rows grouped by status. */
export function List({ issues, columns, openId, fresh, labelColor }: Props) {
  return (
    <div className="list">
      {columns.map((status) => {
        const list = issues.filter((i) => i.status === status);
        if (!list.length) return null;
        return (
          <section key={status} aria-label={STATUS_NAME[status]}>
            <h2 className="group-head">
              <StatusIcon status={status} />
              {STATUS_NAME[status]}
              <span className="count">{list.length}</span>
            </h2>
            {list.map((issue) => (
              <Link
                key={issue.id}
                href={href({ issue: issue.id })}
                className="row"
                data-card={issue.id}
                aria-current={issue.id === openId || undefined}
              >
                <PriorityMark priority={issue.priority} />
                <span className="id">{issue.id}</span>
                <StatusIcon status={issue.status} />
                <span className="title">{issue.title}</span>
                <Meta issue={issue} labelColor={labelColor} className="row-meta" />
                <Spot key={fresh.get(issue.id) ?? 0} actor={issue.assignee} pulse={fresh.has(issue.id)} />
              </Link>
            ))}
          </section>
        );
      })}
    </div>
  );
}
