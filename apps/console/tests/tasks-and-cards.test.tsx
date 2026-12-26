// @vitest-environment jsdom
import { screen } from '@testing-library/react'
import { expect, it } from 'vitest'
import { click, empty, expand, fill, pin, proof, row, workspace } from './workspace'

const summary = { task_id: 'task:42', updated_at: 1800000000, role: 'participant', status: 'planning', my_items: [] }
const plan = {
  topic_id: 'measurement', plan_rev: 'rev2', previous_rev: 'rev1', author: 'route-a', round_no: 3,
  responsible: ['route-a'], reviewers: ['cache-b'], deputies: [], body: 'Use one fixed window',
  digest: '4'.repeat(64), legacy_md5: null, provisioned: false,
  criteria: { baseline: 'last run', metric: 'latency', verify: 'repeat',
    success: 'within 1 percent', failure: 'above tolerance', invalid: 'different builds' },
}
const task = {
  ...summary, lead_id: 'route-a', participants: ['cache-b', 'route-a'], observers: [],
  topics: [{ topic_id: plan.topic_id, round_no: 3, converged: true, status: 'pending', plan_rev: plan.plan_rev }],
  plans: [{ ...plan, status: 'pending', agreed_by: ['route-a'] }],
  plan_history: [{ ...plan, plan_rev: 'rev1', previous_rev: null, body: 'Use full duration' }],
  handoffs: [], handshakes: [], acknowledgments: [], rounds: [], objections: [], items: [], results: [], consultations: [],
}
const card = {
  context_id: 'ctx:42', version: 3, parent_version: 2, group_id: 'pd-routing', task_id: summary.task_id,
  author_agent_id: 'cache-b', mode: 'snapshot', grant_id: null, partial: false, allow_forward: false,
  updated_at: '2026-04-04T01:00:00Z', expires_at: '2026-04-05T01:00:00Z', changed_fields: ['goal'],
  goal: 'Reconcile requests', plan_rev: 'rev2', next: null, progress: null, constraints: [], decisions: [],
  facts: [], hypotheses: [], negative_results: ['oversized sample'], open_questions: [], refs: [],
}
const list = { tasks: [summary], next_cursor: null }
const path = 'tasks/task%3A42'
const openTask = async () => {
  click('Tasks & resume')
  await screen.findByText(/participant ·/)
  click(/^task:42/)
}

it('does not turn a status-only view into a discussion or bootstrap grant', async () => {
  const observer = { ...summary, role: 'observer', my_items: undefined }
  await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json({ ...list, tasks: [observer] })
    if (url === path) return Response.json(observer)
  })
  click('Tasks & resume')
  await screen.findByText(/observer ·/)
  click(/^task:42/)
  await screen.findByText(/Status only · updated/)
  for (const label of ['Resume', 'Plans', 'Discussion', 'Work & handoff', 'Task cards']) {
    expect(screen.queryByRole('button', { name: label })).toBeNull()
  }
})

it('displays field changes and signs only the reviewed plan revision and digest as the current Owner', async () => {
  const calls = await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === path) return Response.json(task)
    if (url === `${path}/agreements`) return Response.json({ status: 'agreed', topic_id: plan.topic_id, plan_rev: plan.plan_rev })
  })
  await openTask()
  await screen.findByText(plan.body)
  click('Plans')
  expand('Changes since rev1 · 1 fields')
  expect(screen.getByText('Use full duration').tagName).toBe('DEL')
  expect(screen.getByRole('button', { name: 'Agree as Owner' })).toHaveProperty('disabled', true)
  proof()
  click('Agree as Owner')
  click('Cancel')
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Agree as Owner')
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  const writes = calls.filter(c => c.method === 'POST')
  expect(writes).toHaveLength(1)
  expect(writes[0]?.body).toEqual({ topic_id: plan.topic_id, plan_rev: 'rev2', digest: plan.digest, decision: 'AGREE' })
  expect(writes[0]?.headers.get('X-Owner-Authorization')).toBe('Bearer synthetic-owner')
})

it('resumes on demand without side effects and scopes pending to the task when knowledge is degraded', async () => {
  const calls = await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === path) return Response.json(task)
    if (url === 'context/bootstrap') return Response.json({
      task_id: task.task_id, task, unread: 2, pending: 4, policy_rev: 9, view_id: empty.view_id,
      event_cursor: row.thread_id, knowledge_available: false, skills: [],
      cards: [{ id: card.context_id, version: card.version, card }],
    })
    if (url === 'inbox?pending=true&task_id=task%3A42') return Response.json(empty)
  })
  await openTask()
  await screen.findByText(plan.body)
  click('Resume')
  await screen.findByText(/Knowledge degraded/)
  expect(screen.getByText('2 unread · 4 pending')).toBeTruthy()
  expect(screen.getByText(card.goal)).toBeTruthy()
  click('Open pending mail')
  await screen.findByText('No pending deliveries.')
  expect(calls.filter(c => c.method !== 'GET').map(c => [c.path, c.body])).toEqual([
    ['context/bootstrap', { task_id: task.task_id }],
  ])
})

it('blocks forced release and claiming when external work is still unknown', async () => {
  const base = { item_id: 'item-1', item_version: 5, assignment_epoch: 3, handoff_id: row.delivery_id }
  await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === path) return Response.json({ ...task,
      items: [{ ...base, plan_rev: plan.plan_rev, topic_id: plan.topic_id, brief: 'Repeat result',
        assignee_id: null, state: 'reassignment_pending', eligible: ['route-a'], reviewers: ['cache-b'],
        plans_ready: true, dependencies_met: true, depends_on: [], pause_reason: 'interrupted', result_id: null }],
      handoffs: [{ ...base, agent_id: 'route-a', previous_agent: 'route-a', reason: 'offline', checked_work: 'pending',
        external_ids: ['job-42'], evidence: [], outcome: 'unknown', reviewer: null, decision: null }],
    })
  })
  await openTask()
  await screen.findByText(plan.body)
  click('Work & handoff')
  expect(screen.getByText(/Do not repeat external work/)).toBeTruthy()
  expect(screen.queryByRole('button', { name: /Approve release|Claim item/ })).toBeNull()
})

it('claims the selected version and pins evidence to its returned assignment epoch for result review', async () => {
  let claimed = false
  const calls = await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === path) return Response.json({ ...task, items: [{
      item_id: 'item-1', item_version: claimed ? 8 : 7, assignment_epoch: claimed ? 4 : 3,
      plan_rev: plan.plan_rev, topic_id: plan.topic_id, brief: 'Measure again',
      assignee_id: claimed ? 'cache-b' : null, state: claimed ? 'claimed' : 'available',
      eligible: ['cache-b'], reviewers: ['route-a'], handoff_id: null, pause_reason: null, result_id: null,
      plans_ready: true, dependencies_met: true, depends_on: [],
    }] })
    if (url === `${path}/items/item-1/claim`) {
      claimed = true
      return Response.json({ status: 'claimed', item_id: 'item-1', item_version: 8, assignment_epoch: 4 })
    }
    if (url === `${path}/results`) return Response.json({
      status: 'submitted', item_id: 'item-1', item_version: 9, assignment_epoch: 4, result_id: row.message_id,
    })
  })
  await openTask()
  await screen.findByText(plan.body)
  click('Work & handoff')
  click('Claim item')
  expect(claimed).toBe(false)
  click('Confirm')
  await screen.findByText('Submit result for independent review')
  expand('Submit result for independent review')
  fill('Original version', 'build-1')
  fill('Finding', 'No change')
  fill('Conditions', 'Steady state')
  expect(screen.getByRole('button', { name: 'Submit result' })).toHaveProperty('disabled', true)
  click('Enter a citation by ID')
  fill('Source ID', pin.source_id)
  fill('Asset ID', pin.asset_id)
  fill('Version', pin.version)
  click('Add citation')
  click('Submit result')
  click('Confirm')
  await screen.findByText(/Submit result · Receipt confirmed/)
  expect(calls.filter(c => c.method === 'POST').map(c => c.body)).toEqual([
    { item_version: 7, plan_rev: 'rev2' },
    { item_id: 'item-1', item_version: 8, assignment_epoch: 4, plan_rev: 'rev2',
      evidence: [pin], result: { original_version: 'build-1', finding: 'No change', conditions: 'Steady state' } },
  ])
})

it('previews revisions, keeps the original deadline, and withdraws the current version using If-Match', async () => {
  let current: typeof card | null = card
  const calls = await workspace(({ path: url, method }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === 'contexts?task_id=task%3A42') return Response.json({ contexts: current ? [current] : [], next_cursor: null })
    if (url === 'contexts' && method === 'POST') {
      current = { ...card, version: 4, goal: 'Count only steady state' }
      return Response.json({ context_id: card.context_id, status: 'published', version: 4, grant_ids: [] })
    }
    if (url === 'contexts/ctx%3A42' && method === 'DELETE') {
      current = null
      return Response.json({ context_id: card.context_id, status: 'revoked', version: 4 })
    }
  })
  click('Context cards')
  await screen.findByText('task:42')
  click('task:42')
  await screen.findByText(card.goal)
  click('New revision')
  fill('Goal', 'Count only steady state')
  click('Preview snapshot')
  expect(screen.getByText(/Existing field followers/)).toBeTruthy()
  expect(calls.every(c => c.method === 'GET')).toBe(true)
  click('Confirm')
  await screen.findByText('Count only steady state')
  const write = calls.find(c => c.method === 'POST')
  expect(write?.headers.get('If-Match')).toBe('"3"')
  expect(write?.body).toMatchObject({ context_id: 'ctx:42', task_id: 'task:42', negative_results: card.negative_results })
  expect(write?.body).not.toHaveProperty('ttl_seconds')
  expect(write?.body).not.toHaveProperty('audience')
  click('Revoke card')
  click('Confirm')
  await screen.findByText('No visible cards for this task.')
  expect(calls.find(c => c.method === 'DELETE')?.headers.get('If-Match')).toBe('"4"')
})

it('shows only the requested fields in a follow approval and never trusts a supplied card ID alone', async () => {
  const request = { request_id: row.thread_id, author_agent_id: 'cache-b', reader_agent_id: 'route-a',
    mode: 'follow', fields: ['goal'], context_id: card.context_id, expires_at: card.expires_at }
  const calls = await workspace(({ path: url }) => {
    if (url === 'tasks?mine=true') return Response.json(list)
    if (url === 'contexts?task_id=task%3A42') return Response.json({ contexts: [card], next_cursor: null })
    if (url === 'context-requests?task_id=task%3A42') return Response.json({ requests: [
      request, { ...request, request_id: row.message_id, context_id: 'not-my-card' },
    ], next_cursor: null })
    if (url === 'grants?task_id=task%3A42') return Response.json({ grants: [], next_cursor: null })
    if (url === 'grants') return Response.json({ status: 'granted', context_id: card.context_id, version: 3, grant_id: row.delivery_id })
  })
  click('Context cards')
  await screen.findByText('task:42')
  click('task:42')
  await screen.findByText(card.goal)
  click('Readers & requests')
  await screen.findByText(/No matching author-owned/)
  fill('My snapshot', card.context_id)
  click('Review reader access')
  expect(screen.getByText(card.goal)).toBeTruthy()
  expect(screen.queryByText('oversized sample')).toBeNull()
  click('Confirm')
  await screen.findByText(/Receipt confirmed/)
  expect(calls.find(c => c.method === 'POST')?.body).toEqual({ context_id: card.context_id, version: 3,
    request_id: request.request_id, reader_agent_id: 'route-a', mode: 'follow', fields: ['goal'], ttl_seconds: 3600 })
})
