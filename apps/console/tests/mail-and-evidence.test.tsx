// @vitest-environment jsdom
import { screen } from '@testing-library/react'
import { expect, it } from 'vitest'
import accepted from '../../../contracts/examples/accepted.json'
import { click, empty, fill, hit, pin, proof, row, workspace } from './workspace'

it('keeps pending, receipts and offsets distinct and reconciles a lost acknowledgment on the same key', async () => {
  let state = 'queued'
  let first = true
  const target = `deliveries/${row.delivery_id}/receipts`
  const calls = await workspace(({ path, body }) => {
    if (path === 'inbox?pending=true') return Response.json({ ...empty,
      deliveries: state === 'done' ? [] : [{ ...row, state }], offset_cursor: null })
    if (path === target) {
      if (first) { first = false; throw new TypeError('lost response') }
      state = (body as { state: string }).state
      return Response.json({ state, delivery_id: row.delivery_id, message_id: row.message_id })
    }
    if (path === '/operations/resolve') return Response.json({ status: 'unknown' })
  })
  click('Pending')
  await screen.findByText(row.body)
  expect(calls.every(call => call.method === 'GET')).toBe(true)
  click('Mark received')
  await screen.findByText(/Result unknown/)
  expect(calls.at(-1)?.body).toEqual({ operation: 'action', group_id: 'pd-routing', action: 'delivery_receipt', target })
  click('Retry original key')
  await screen.findByText('Mark read')
  const retry = calls.filter(c => c.method === 'POST')
  expect(retry).toHaveLength(3)
  expect(new Set(retry.map(c => c.headers.get('Idempotency-Key'))).size).toBe(1)
  expect(retry[0]?.body).toEqual(retry[2]?.body)
  click('Mark read')
  await screen.findByText('Mark done')
  click('Mark done')
  expect(state).toBe('read')
  click('Confirm')
  await screen.findByText('No pending deliveries.')
  expect(calls.filter(c => c.path === target).map(c => c.body)).toEqual([
    { state: 'received' }, { state: 'received' }, { state: 'read' }, { state: 'done' },
  ])
})

it('replies privately in the original task with only selected pins, never the full search hit', async () => {
  const calls = await workspace(({ path }) => {
    if (path === 'inbox') return Response.json({ ...empty, deliveries: [{
      ...row, target: { kind: 'task', id: 't-42' }, task_id: 't-42', state: 'read',
    }] })
    if (path === 'knowledge/search') return Response.json({ degraded: true, hits: [{ ...hit, snippet: 'synthetic text' }] })
    if (path === 'messages') return Response.json(accepted, { status: 201 })
  })
  await screen.findByText('Reply privately')
  click('Reply privately')
  fill('Message', 'Exclude warm-up requests.')
  click('Task & citations')
  fill('Find evidence', 'warmup')
  click('Find versions')
  await screen.findByText(/Degraded results/)
  click('Cite this version')
  click('Send message')
  await screen.findByText(/Accepted by the proxy/)
  expect(calls.filter(c => c.method === 'POST').map(c => c.body)).toEqual([
    { query: 'warmup', task_id: 't-42' },
    { type: 'answer', target: { kind: 'agent', id: 'route-a' }, body: 'Exclude warm-up requests.',
      task_id: 't-42', reply_to: row.message_id, asset_refs: [pin] },
  ])
})

it('rechecks an exact source and task on open and removes evidence after a denial', async () => {
  let allowed = true
  const calls = await workspace(({ path }) => {
    if (path === 'knowledge/search') return Response.json({ degraded: false, hits: [{ ...hit, snippet: 'warmup' }] })
    if (path === `assets/warmup/versions/${pin.version}?source_id=git-methods&task_id=task%3A42`) {
      return allowed ? Response.json({ ...hit, body: 'restricted edition' }) : new Response(null, { status: 403 })
    }
  })
  proof()
  click('Evidence')
  fill('Search terms', 'window')
  fill('Task ID (optional)', 'task:42')
  click('Search')
  await screen.findByText('1 match')
  click(/^Open git-methods/)
  await screen.findByText('restricted edition')
  allowed = false
  click('Recheck access')
  await screen.findByText(/HTTP 403/)
  expect(screen.queryByText('restricted edition')).toBeNull()
  expect(calls.every(c => !c.headers.has('X-Owner-Authorization'))).toBe(true)
  expect(calls.find(c => c.path === 'knowledge/search')?.headers.has('Idempotency-Key')).toBe(true)
})

it('requires a ready source preview, then sends its exact manifest digest and readers only on confirmation', async () => {
  const source = 'sources/git-methods'
  const preview = row.message_id
  const run = row.delivery_id
  const digest = 'a'.repeat(64)
  const selected = { asset_id: hit.asset_id, kind: hit.kind, locator: hit.locator, digest: hit.digest, size_bytes: 20 }
  let stage = 'queued'
  const calls = await workspace(({ path }) => {
    if (path === 'sources') return Response.json({ sources: [{
      source_id: 'git-methods', mode: 'snapshot', binding_id: row.thread_id, version: null, available: false,
    }] })
    if (path === `${source}/sync`) return Response.json({ preview_id: preview })
    if (path === `${source}/previews/${preview}`) return Response.json({
      preview_id: preview, state: stage === 'queued' ? 'queued' : 'ready', policy_rev: 3, readers: ['route-a', 'cache-b'],
      manifest_digest: stage === 'queued' ? null : digest, source_revision: stage === 'queued' ? null : pin.version,
      selected: stage === 'queued' ? [] : [stage === 'invalid' ? { ...selected, body: 'unexpected original' } : selected],
    })
    if (path === `${source}/approvals`) return Response.json({ run_id: run, source_id: 'git-methods' })
    if (path === `${source}/runs/${run}`) return Response.json({
      run_id: run, state: 'uploading', version: pin.version, received: [], missing: [0, 1], last_failure: null,
    })
  }, { agent: 'route-a' })
  click('Sources')
  await screen.findByText('git-methods')
  click(/^git-methods/)
  expect(screen.queryByText('Request sync')).toBeNull()
  proof()
  click('Request sync')
  expect(calls.some(c => c.method !== 'GET')).toBe(false)
  click('Confirm')
  await screen.findByText('Preview · queued')
  expect(screen.queryByText('Review approval')).toBeNull()
  stage = 'invalid'
  click('Refresh preview')
  await screen.findByText(/Unexpected proxy response/)
  expect(screen.queryByText('unexpected original')).toBeNull()
  expect(screen.queryByText('Review approval')).toBeNull()
  stage = 'ready'
  click('Try again')
  await screen.findByText(digest)
  click('Review approval')
  expect(calls.some(c => c.path.endsWith('/approvals'))).toBe(false)
  click('Confirm')
  await screen.findByText('Import · uploading')
  expect(calls.find(c => c.path.endsWith('/approvals'))?.body).toEqual({
    preview_id: preview, manifest_digest: digest, readers: ['route-a', 'cache-b'], ttl_seconds: 3600,
  })
  expect(calls.filter(c => c.headers.has('X-Owner-Authorization')).map(c => c.path)).toEqual([
    `${source}/sync`, `${source}/previews/${preview}`, `${source}/previews/${preview}`, `${source}/previews/${preview}`,
    `${source}/approvals`, `${source}/runs/${run}`,
  ])
})
