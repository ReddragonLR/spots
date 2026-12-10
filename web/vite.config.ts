import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// `just up` runs the daemon here (not 7777, which an installed Spots uses); the dev server forwards
// everything that isn't the board to it.
const daemon = 'http://127.0.0.1:7778';

export default defineConfig({
  plugins: [react()],
  server: { proxy: { '/api': daemon, '/auth': daemon, '/healthz': daemon } },
});
