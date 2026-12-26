// @vitest-environment jsdom
import { act, screen } from '@testing-library/react'
import { expect, it } from 'vitest'
import { click, expand, fill, proof, row, workspace } from './workspace'

const settings = {
  session_id: row.thread_id, available: false, version: 0, model: null, grants: [], capture: 'off', capture_max: 'off',
  retention_seconds: 0, providers: { openai: 'disabled', a: 'disabled_missing', 'token-factory': 'disabled_unverified' },
}
const trace = {
  model: 'openai-mock', trace_id: row.delivery_id, started_at: 1800000000, expires_at: 1800000600,
  elapsed_ms: 3, capture: 'trace_context', status: 'completed', usage: null,
}

it('does not treat discovery, Owner proof or a denied model policy as enablement', async () => {
  const calls = await workspace(({ path }) => {
    if (path === 'models') return Response.json(settings)
  })
  click('Private model')
  expect(calls.some(c => c.path === 'models')).toBe(false)
  proof()
  await screen.findByText(/Proxy unavailable/)
  expect(screen.queryByText('Change synthetic route or recording')).toBeNull()
  expect(screen.queryByText('Test the local mock')).toBeNull()
  expect(calls.filter(c => c.headers.has('X-Owner-Authorization')).map(c => c.path)).toEqual(['models'])
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  expect([sessionStorage.length, localStorage.length]).toEqual([0, 0])
  click('Remove Owner proof')
  expect(screen.queryByText(settings.session_id)).toBeNull()
})

it.each([true, false])('only sends an explicit, fixed mock sample once (response: %s)', async success => {
  const path = '/model/v1/chat/completions'
  const calls = await workspace(call => {
    if (call.path === 'models') return Response.json({
      ...settings, available: true, version: 1, model: 'openai-mock',
      capture: 'trace_context', capture_max: 'trace_context', grants: ['model.route', 'model.trace', 'model.context'],
    })
    if (call.path === path) return success
      ? Response.json({ id: trace.trace_id, model: 'openai-mock', object: 'chat.completion' })
      : Promise.reject(new Error('response lost'))
  })
  proof()
  click('Private model')
  await screen.findByText('Test the local mock')
  expand('Test the local mock')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Send one sample')
  await screen.findByText(success ? /Completed ·/ : /Do not resend/)
  click('Send one sample')
  const sent = calls.filter(c => c.method !== 'GET')
  expect(sent).toHaveLength(1)
  expect(sent[0]).toMatchObject({ path, method: 'POST', body: {
    model: 'openai-mock', messages: [{ role: 'user', content: 'lab: compare window_ms=60000' }],
    capture: 'trace_context', context: { excerpt: 'window_ms=60000' },
  } })
  expect(sent[0]?.headers.get('X-Owner-Authorization')).toBe('Bearer synthetic-owner')
  expect(sent[0]?.headers.has('Idempotency-Key')).toBe(true)
  click('Remove Owner proof')
  expect(screen.queryByText('Send one sample')).toBeNull()
})

it('clears in-flight private reads on proof removal and ignores late responses', async () => {
  const late = Promise.withResolvers<Response>()
  const calls = await workspace(({ path }) => {
    if (path === 'models') return Response.json(settings)
    if (path === 'models/traces') return Response.json({ traces: [trace], next_cursor: null })
    if (path === `models/traces/${trace.trace_id}`) return late.promise
  })
  proof()
  click('Private model')
  await screen.findByText('View private history')
  click('View private history')
  await screen.findByText('Open trace')
  await act(async () => { click('Open trace') })
  click('Remove Owner proof')
  expect(calls.at(-1)?.signal?.aborted).toBe(true)
  await act(async () => { late.resolve(Response.json({ trace, context: { excerpt: 'build=[redacted]', asset: null } })) })
  expect(screen.queryByText(/build=/)).toBeNull()
  expect(screen.queryByText(trace.trace_id)).toBeNull()
})

it('separates deleting history, stopping recording and disabling forwarding', async () => {
  let exists = true
  let version = 4
  const calls = await workspace(({ path, method }) => {
    if (path === 'models' && method === 'GET') return Response.json({ ...settings, available: true,
      model: version === 6 ? null : 'openai-mock', grants: version === 6 ? [] : version === 5 ? ['model.route'] :
        ['model.route', 'model.trace'], version, capture: version === 4 ? 'trace' : 'off', capture_max: 'trace',
    })
    if (path === 'models') return Response.json({ status: 'configured', version: ++version })
    if (path === 'models/traces') return Response.json({ traces: exists ? [trace] : [], next_cursor: null })
    if (path === `models/traces/${trace.trace_id}` && method === 'DELETE') {
      exists = false
      return Response.json({ status: 'deleted', trace_id: trace.trace_id })
    }
  })
  proof()
  click('Private model')
  await screen.findByText('View private history')
  expect(screen.queryByText('Trace + redacted excerpt')).toBeNull()
  click('View private history')
  await screen.findByText('Delete trace')
  click('Delete trace')
  expect(exists).toBe(true)
  click('Confirm')
  await screen.findByText('No readable traces on this page.')
  click('Stop recording')
  click('Confirm')
  await screen.findByText('model.route · v5')
  click('Disable forwarding')
  click('Confirm')
  await screen.findByText('Off · original connection')
  expect(calls.filter(c => c.method !== 'GET').map(c => [c.method, c.path, c.body])).toEqual([
    ['DELETE', `models/traces/${trace.trace_id}`, undefined],
    ['POST', 'models', { version: 4, model: 'openai-mock', capture: 'off', grants: ['model.route'] }],
    ['POST', 'models', { version: 5, model: null, capture: 'off', grants: [] }],
  ])
  expect(calls.filter(c => c.path.startsWith('models')).every(c =>
    c.headers.get('X-Owner-Authorization') === 'Bearer synthetic-owner')).toBe(true)
})

const entry = { expert_id: 'support-expert', exposure_id: row.thread_id, service: 'Warmup windows',
  scope: 'Steady state', quota: 3, remaining: 2, expires_at: 1900000000 }
const question = {
  expert_id: entry.expert_id, requester_id: 'fde-d', exposure_id: entry.exposure_id, question: 'Where to start?',
  product_version: 'v4.2', question_id: row.message_id, thread_id: row.message_id, reply_to: null,
  status: 'pending', answer: null,
}
const edition = {
  evidence: { source_id: 'triage-fde', asset_id: 'latency', version: 'public-1' }, product_version: 'v4.2',
  symptom: 'Increased latency', environment: 'Synthetic', reproduction: 'Repeat requests',
  cause_status: 'hypothesis', cause: 'May include warmup', steps: ['Exclude warmup'], fix: null,
  verification: 'Compare steady state', counterexample: 'Sets differ', maintainer: 'Support',
}

it('isolates support from regular group reads and addresses exactly one open service', async () => {
  const calls = await workspace(({ path, method }) => {
    if (path === 'experts') return Response.json({ experts: [entry] })
    if (path === 'experts/questions') return method === 'GET' ? Response.json({ questions: [], next_cursor: null }) :
      Response.json({ status: 'pending', thread_id: row.message_id, question_id: row.message_id })
  }, { group: 'fde-support', agent: 'fde-d' })
  await screen.findByText(entry.service)
  expect(screen.queryByText('Mail')).toBeNull()
  expect(screen.queryByText('Private model')).toBeNull()
  expand('Ask this expert')
  fill('Product version', 'v4.2')
  fill('Question', 'https://example.invalid')
  click('Review question')
  expect(screen.queryByRole('dialog')).toBeNull()
  fill('Question', question.question)
  click('Review question')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  expect(calls.filter(c => c.method === 'POST').map(c => c.body)).toEqual([{
    exposure_id: entry.exposure_id, product_version: 'v4.2', question: question.question,
  }])
})

it('requires expert Owner review of one jointly readable edition, never an internal case or free-form answer', async () => {
  const path = `experts/questions/${question.question_id}`
  const calls = await workspace(({ path: url }) => {
    if (url === 'experts') return Response.json({ experts: [] })
    if (url === 'experts/questions') return Response.json({ questions: [question], next_cursor: null })
    if (url === `${path}/cases`) return Response.json({ cases: [edition] })
    if (url === `${path}/answer`) return Response.json({ status: 'answered', question_id: question.question_id })
  }, { group: 'another-desk', support: true, agent: entry.expert_id })
  await screen.findByText(question.question)
  click('Check jointly readable cases')
  await screen.findByText(edition.cause)
  expect(screen.getByRole('button', { name: 'Review this answer' })).toHaveProperty('disabled', true)
  proof()
  click('Review this answer')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  const reads = calls.filter(c => c.headers.has('X-Owner-Authorization'))
  expect(reads.map(c => c.path)).toEqual([`${path}/answer`])
  expect(reads[0]?.body).toEqual({ reviewed: true, evidence: edition.evidence })
})

it('rejects unrelated support questions before rendering them', async () => {
  await workspace(({ path }) => {
    if (path === 'experts') return Response.json({ experts: [] })
    if (path === 'experts/questions') return Response.json({ questions: [question], next_cursor: null })
  }, { group: 'fde-support', agent: 'fde-e' })
  await screen.findByText(/Questions do not match/)
  expect(screen.queryByText(question.question)).toBeNull()
})

const bindings = 'agents/cache-b/bindings'
const revision = { asset_id: row.message_id, version: '2' }
const skill = { source_id: 'library', ...revision, digest: 'a'.repeat(64), name: 'Window check', trigger: 'Same request set' }

it('keeps private memory behind Owner access and refuses stale edits without replay', async () => {
  const note = { id: row.delivery_id, version: 3 }
  const calls = await workspace(({ path, method }) => {
    if (path === bindings) return Response.json({ skills: [], recommended: [] })
    if (path === '/me/memories') return Response.json({ memories: [note], next_cursor: null })
    if (path === `/me/memories/${note.id}`) return method === 'GET' ?
      Response.json({ ...note, scope: 'private', body: 'synthetic note' }) : new Response(null, { status: 412 })
  })
  click('Library')
  click('Private notes')
  expect(calls.some(c => c.path.includes('memories'))).toBe(false)
  proof()
  await screen.findByText(note.id)
  click(new RegExp(note.id))
  await screen.findByDisplayValue('synthetic note')
  fill('Private text', 'corrected note')
  click('Review edit')
  expect(screen.getByText(/withdraw every dependent draft/)).toBeTruthy()
  click('Confirm')
  await screen.findByText(/Reload before changing this version/)
  const writes = calls.filter(c => c.method !== 'GET')
  expect(writes).toHaveLength(1)
  expect(writes[0]?.headers.get('If-Match')).toBe('"3"')
  expect(writes[0]?.headers.get('X-Owner-Authorization')).toBe('Bearer synthetic-owner')
  expect(writes[0]?.method).toBe('PATCH')
  click('Remove Owner proof')
  expect(screen.queryByDisplayValue('corrected note')).toBeNull()
})

it('does not bind or install recommendations and locks only an already bound digest', async () => {
  const calls = await workspace(({ path, method }) => {
    if (path === bindings && method === 'GET') return Response.json({ skills: [skill], recommended: [
      { ...skill, version: '3', digest: 'b'.repeat(64), name: 'Recommended replacement' },
    ] })
    if (path === `${bindings}?task_id=t-42`) return Response.json({ skills: [], recommended: [] })
    if (path === bindings && method === 'PUT') return Response.json({ ...revision, status: 'locked' })
  })
  proof()
  click('Library')
  await screen.findByText(/Window check/)
  expect(screen.getByText('Bind exact version')).toBeTruthy()
  fill('Inspect task locks', 't-42')
  click('Load locks')
  await screen.findByText('Lock for task')
  click('Lock for task')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  expect(calls.filter(c => c.headers.has('X-Owner-Authorization')).map(c => c.body)).toEqual([{
    action: 'lock', asset: { ...revision, source_id: 'library' }, digest: skill.digest, task_id: 't-42',
  }])
})

it('submits only the decision and exact public review digest, never the candidate text', async () => {
  const review_digest = 'e'.repeat(64)
  const calls = await workspace(({ path, method }) => {
    if (path === bindings) return Response.json({ skills: [], recommended: [] })
    if (path === 'reviews' && method === 'GET') return Response.json({ next_cursor: null,
      reviews: [{ ...revision, kind: 'skill', status: 'submitted' }] })
    if (path === `reviews/${revision.asset_id}/versions/2`) return Response.json({ ...revision, status: 'submitted',
      digest: skill.digest, review_digest, candidate: {
        kind: 'skill', name: skill.name, trigger: skill.trigger, body: 'Compare fixed windows', verification: 'Inspect',
        counterexample: 'Different requests', audience: ['route-a', 'cache-b'], reviewer: 'cache-b',
        dependencies: [], resources: [], allow_bind: true, allow_install: false,
      } })
    if (path === 'reviews') return Response.json({ ...revision, status: 'approved' })
  })
  proof()
  click('Library')
  click('Drafts & review')
  await screen.findByText('submitted')
  click(/skill submitted/)
  await screen.findByText('Compare fixed windows')
  click('Approve revision')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  expect(calls.find(c => c.method === 'POST')?.body).toEqual({ action: 'approve', ...revision, review_digest })
})
