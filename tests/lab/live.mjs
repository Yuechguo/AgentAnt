// Invoked only by test_clients.py after the disposable database and both
// proxies have started. A missing session or service is a failure, not a skip.
export default {
  test: {
    include: ['tests/proxy.live.ts'],
    environment: 'node',
    testTimeout: 15_000,
  },
}
