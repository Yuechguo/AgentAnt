import { defineConfig } from 'vite'

const proxy = 'http://127.0.0.1:8787'

export default defineConfig({
  base: '/console/',
  server: {
    host: '127.0.0.1',
    cors: false,
    proxy: { '/ant/v1': proxy, '/healthz': proxy },
  },
})
