import { type ReactNode, useEffect, useRef, useState } from 'react';

export interface Command {
  label: string;
  hint?: string;
  icon?: ReactNode;
  run: () => void;
  /** Keep the palette open, e.g. to switch to a picker. */
  keep?: boolean;
}

/**
 * ⌘K and the S/P/A/L pickers: a native modal dialog (focus trap, Esc, focus return)
 * around an ARIA combobox.
 */
export function Palette({
  placeholder,
  items,
  create,
  onClose,
}: {
  placeholder: string;
  items: Command[];
  /** An extra command made from free text, e.g. a new label. */
  create?: (text: string) => Command | null;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);

  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  // A new picker (S, P, A or L chosen from ⌘K) starts empty.
  useEffect(() => {
    setQuery('');
    setActive(0);
  }, [placeholder]);
  useEffect(() => {
    document.getElementById(`palette-${active}`)?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  // ponytail: substring match on every word; fuzzy ranking if the lists get long.
  const shown = items.filter((c) => words.every((w) => c.label.toLowerCase().includes(w))).slice(0, 60);
  const extra = query.trim() ? create?.(query.trim()) : null;
  if (extra) shown.push(extra);

  const pick = (c: Command | undefined) => {
    if (!c) return;
    if (!c.keep) dialog.current?.close();
    c.run();
  };

  return (
    <dialog
      ref={dialog}
      className="palette"
      aria-label={placeholder}
      onClose={onClose}
      onClick={(e) => e.target === dialog.current && dialog.current.close()}
    >
      <input
        role="combobox"
        aria-expanded="true"
        aria-controls="palette-list"
        aria-autocomplete="list"
        aria-activedescendant={shown[active] ? `palette-${active}` : undefined}
        aria-label={placeholder}
        placeholder={placeholder}
        value={query}
        autoFocus
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
        }}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') setActive((a) => Math.min(a + 1, shown.length - 1));
          else if (e.key === 'ArrowUp') setActive((a) => Math.max(a - 1, 0));
          else if (e.key === 'Enter') pick(shown[active]);
          else return;
          e.preventDefault();
        }}
      />
      {shown.length ? (
        <ul id="palette-list" role="listbox" aria-label={placeholder}>
          {shown.map((c, i) => (
            <li
              key={`${i}-${c.label}`}
              id={`palette-${i}`}
              role="option"
              aria-selected={i === active}
              onMouseMove={() => setActive(i)}
              onClick={() => pick(c)}
            >
              {c.icon}
              <span>{c.label}</span>
              {c.hint && <span className="hint">{c.hint}</span>}
            </li>
          ))}
        </ul>
      ) : (
        <p className="none">Nothing matches “{query}”.</p>
      )}
    </dialog>
  );
}
