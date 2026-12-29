import %plugin%
import { defineConfig } from 'vite'

// The Hive admin panel, built apart from the rest of the project: `npm run build:admin`.
export default defineConfig({
  base: '%url%/',
  plugins: [%call%],
  publicDir: false,
  build: { outDir: 'dist-admin', rollupOptions: { input: 'admin.html' } },
  // To work on it: `npx vite --config vite.admin.config.ts`, then open %url%/admin.html.
  server: { proxy: { '%url%/api': 'http://127.0.0.1:5000' } },
})
