import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// Served by `kc serve` at /room/. `npm run dev` proxies everything else to a running kc serve.
const kc = 'http://127.0.0.1:7878'
export default defineConfig({
  base: '/room/',
  plugins: [react()],
  server: {
    port: 5190,
    proxy: { '/tasks': kc, '/v1': kc, '/kairos': kc, '/health': kc },
  },
})
