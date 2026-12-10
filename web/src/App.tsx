import { useEffect, useState } from 'react';
import { session } from './api';

type State = 'loading' | 'offline' | 'signed-out' | 'ready';

export function App() {
  const [state, setState] = useState<State>('loading');
  useEffect(() => {
    session().then(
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

function Shell() {
  return (
    <div className="shell">
      <nav aria-label="Main">
        <div className="brand">
          <span className="dot" aria-hidden="true" /> Spots
        </div>
        <a href="/" aria-current="page">
          My issues
        </a>
        <h2>Projects</h2>
        <p className="muted">No projects yet</p>
        <h2>Views</h2>
        <p className="muted">No saved views</p>
      </nav>
      <main>
        <header>
          <h1>My issues</h1>
        </header>
        <p className="empty">No issues yet</p>
      </main>
    </div>
  );
}
