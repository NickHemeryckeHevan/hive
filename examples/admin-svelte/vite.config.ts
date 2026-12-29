import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vite'

// The panel comes from this repository. In a project of your own `hive admin front --write` copies
// it into src/, and `preserveSymlinks` is not needed.
export default defineConfig({
  base: '/admin/',
  plugins: [svelte()],
  resolve: { preserveSymlinks: true },
  build: { rollupOptions: { input: 'admin.html' } },
  // `npm run dev` with the panel running on port 5000: open /admin/admin.html.
  server: { proxy: { '/admin/api': 'http://127.0.0.1:5000' } },
})
