import { resolve } from 'node:path'
import { defineConfig } from 'vite'

const proxy = 'http://127.0.0.1:8787'

export default defineConfig({
  base: '/console/',
  build: {
    rolldownOptions: {
      input: {
        index: resolve(import.meta.dirname, 'index.html'),
        install: resolve(import.meta.dirname, 'install/index.html'),
      },
    },
  },
  server: {
    host: '127.0.0.1',
    cors: false,
    proxy: { '/ant/v1': proxy, '/healthz': proxy },
  },
})
