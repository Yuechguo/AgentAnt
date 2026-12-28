// @vitest-environment jsdom
import { act, fireEvent, screen, within } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import capabilities from '../../../contracts/examples/capabilities.json'
import { connect } from '../src/api'
import type { ThreadMessage } from '../src/protocol'
import { click, fill, proof, row, workspace } from './workspace'

const features = ['conversation_history']
const binding = { group_id: 'pd-routing', agent_id: 'cache-b', membership_epoch: 1 }
const root = {
  ...row, created_at: 1700000000, state: 'read', target: { kind: 'group', id: binding.group_id },
}
const reply: ThreadMessage = {
  thread_id: root.thread_id, message_id: crypto.randomUUID(), reply_to: root.message_id,
  from_agent_id: binding.agent_id, target: { kind: 'agent', id: root.from_agent_id },
  type: 'answer', created_at: root.created_at + 10, body: 'Only the second run had a warmup.',
}
const outgoing: ThreadMessage = {
  ...reply, message_id: crypto.randomUUID(), thread_id: crypto.randomUUID(), reply_to: null,
  target: { kind: 'agent', id: 'review-c' }, type: 'question', created_at: root.created_at - 5,
  body: '请核对 <img src="not-an-image"> 的结果',
}
function summary({ message_id, thread_id, target, from_agent_id, created_at, body }: ThreadMessage) {
  return {
    thread_id, scope: 'agent', task_id: null, message_count: 1,
    latest: { message_id, target, from_agent_id, created_at, preview: body },
  }
}
const group = { ...summary(reply), scope: 'group', message_count: 2 }
const direct = summary(outgoing)
const list = { ...binding, threads: [group, direct], next_cursor: null }
const path = (id: string) => `threads/${id}/messages?order=desc`
const details = { thread_id: group.thread_id, messages: [reply, root], next_cursor: null }
const sent = { thread_id: direct.thread_id, messages: [outgoing], next_cursor: null }
const timeline = () => within(screen.getByRole('list', { name: 'Messages, oldest first' }))

it('shows a group message and its private reply in order, including sent-only threads without loading every body', async () => {
  const calls = await workspace(({ path: url }) => {
    if (url === 'threads') return Response.json(list)
    if (url === path(group.thread_id)) return Response.json(details)
    if (url === path(direct.thread_id)) return Response.json(sent)
  }, { features })
  proof()
  click('Conversations')
  await screen.findByText(root.body, { selector: 'p' })
  expect(timeline().getAllByRole('listitem').map(item => item.querySelector('p')?.textContent))
    .toEqual([root.body, reply.body])
  expect(timeline().getByText('route-a → Group · pd-routing')).toBeTruthy()
  expect(timeline().getByText('cache-b → Direct · route-a')).toBeTruthy()
  expect(timeline().getByText('Incoming · question · read')).toBeTruthy()
  expect(timeline().getByText('Sent · answer')).toBeTruthy()
  expect(screen.getByText('Group · 2 messages')).toBeTruthy()
  expect(calls.slice(2).map(c => c.path)).toEqual(['threads', path(group.thread_id)])
  fill('Filter this page', 'no matches')
  expect(screen.queryByRole('article')).toBeNull()
  expect(screen.getByText(/No matching conversations/)).toBeTruthy()
  fill('Filter this page', 'REVIEW-C')
  await screen.findByText(outgoing.body, { selector: 'p' })
  expect(timeline().getByText('cache-b → Direct · review-c')).toBeTruthy()
  expect(document.querySelector('img')).toBeNull()
  expect(calls.slice(2).map(c => c.path)).toEqual(['threads', path(group.thread_id), path(direct.thread_id)])
  for (const call of calls.slice(2)) {
    expect(call.method).toBe('GET')
    expect(call.headers.get('Authorization')).toBe('Bearer synthetic-session')
    expect(call.headers.has('X-Owner-Authorization')).toBe(false)
    expect(call.body).toBeUndefined()
  }
  expect([localStorage.length, sessionStorage.length]).toEqual([0, 0])
})

it('revalidates both directions of paging, hides stale previews on denial and recovers from the beginning', async () => {
  let revoked = false
  const calls = await workspace(({ path: url }) => {
    if (url === 'threads') return Response.json({ ...list, threads: [group], next_cursor: reply.message_id })
    if (url === `threads?after=${reply.message_id}`) return Response.json({ ...list, threads: [direct] })
    if (url === path(group.thread_id)) return Response.json({ ...details, messages: [reply], next_cursor: reply.message_id })
    if (url === `${path(group.thread_id)}&after=${reply.message_id}`) return Response.json({ ...details, messages: [root] })
    if (url === path(direct.thread_id)) return revoked ? new Response(null, { status: 410 }) : Response.json(sent)
  }, { features })
  click('Conversations')
  await screen.findByText('Older messages')
  click('Older messages')
  await screen.findByText(root.body, { selector: 'p' })
  expect(timeline().queryByText(reply.body)).toBeNull()
  click('Newer messages')
  await screen.findByText(reply.body, { selector: 'p' })
  expect(screen.queryByText(root.body)).toBeNull()
  click('Older conversations')
  await screen.findByText(outgoing.body, { selector: 'p' })
  click('Newer conversations')
  await screen.findByText(reply.body, { selector: 'p' })
  expect(calls.filter(c => c.path === path(group.thread_id))).toHaveLength(3)
  revoked = true
  click('Older conversations')
  await screen.findByRole('alert')
  expect(document.body.textContent).not.toContain(outgoing.body)
  expect(screen.queryByRole('article')).toBeNull()
  click('Reload latest conversations')
  await screen.findByText(reply.body, { selector: 'p' })
  expect(calls.at(-2)?.path).toBe('threads')
})

it('ignores a superseded response and clears the page after revocation', async () => {
  const late = Promise.withResolvers<Response>()
  let reads = 0
  const calls = await workspace(({ path: url }) => {
    if (url === 'threads') return ++reads === 1 ? Response.json(list) : new Response(null, { status: 401 })
    if (url === path(group.thread_id)) return late.promise
    if (url === path(direct.thread_id)) return Response.json(sent)
  }, { features })
  await act(async () => { click('Conversations') })
  click(/review-c/)
  await screen.findByText(outgoing.body, { selector: 'p' })
  expect(calls.find(c => c.path === path(group.thread_id))?.signal?.aborted).toBe(true)
  await act(async () => { late.resolve(Response.json(details)) })
  expect(screen.queryByText(root.body, { selector: 'p' })).toBeNull()
  click('Refresh history')
  await screen.findByLabelText('Temporary bearer token')
  expect(document.body.textContent).not.toContain(outgoing.body)
})

it('keeps a selected conversation on an automatic reorder and removes it when access changes', async () => {
  let threads = [group, direct]
  await workspace(({ path: url }) => {
    if (url === 'threads') return Response.json({ ...list, threads })
    if (url === path(group.thread_id)) return Response.json(details)
    if (url === path(direct.thread_id)) return Response.json(sent)
  }, { features })
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
  try {
    await act(async () => { click('Conversations') })
    const auto = screen.getByLabelText('Auto-refresh')
    fireEvent.click(auto)
    threads = [direct, group]
    await act(async () => { await vi.advanceTimersByTimeAsync(31_000) })
    expect(screen.getAllByRole('button', { name: /message/ })[0]?.textContent).toContain(reply.body)
    fireEvent.click(auto)
    await act(async () => { await vi.advanceTimersByTimeAsync(31_000) })
    expect(screen.getAllByRole('button', { name: /message/ })[0]?.textContent).toContain(outgoing.body)
    expect(timeline().getByText(root.body)).toBeTruthy()
    threads = []
    await act(async () => { await vi.advanceTimersByTimeAsync(31_000) })
    expect(screen.getByText(/No conversations visible/)).toBeTruthy()
    expect(document.body.textContent).not.toContain(root.body)
  } finally {
    vi.useRealTimers()
  }
})

it('rejects mismatched bindings, unrelated private replies, reflected credentials and invalid cursors', async () => {
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ ...capabilities, features }))
    .mockResolvedValueOnce(Response.json({ groups: [binding] }))
  const session = await connect('synthetic-session', new AbortController().signal, vi.fn(), request)
  const stranger = { ...reply, from_agent_id: 'other' }
  for (const change of [{ agent_id: 'other' }, { group_id: 'other' }, { membership_epoch: 2 },
    { threads: [summary(stranger)] }, { next_cursor: root.message_id }]) {
    request.mockResolvedValueOnce(Response.json({ ...list, ...change }))
    await expect(session.conversations()).rejects.toThrow(/does not match/)
  }
  for (const messages of [[stranger], [outgoing], [reply, reply]]) {
    request.mockResolvedValueOnce(Response.json({ ...details, messages }))
    await expect(session.conversation(group.thread_id)).rejects.toThrow(/do not match/)
  }
  request.mockResolvedValueOnce(Response.json({ ...details, messages: [{ ...reply, body: 'synthetic-session' }] }))
  await expect(session.conversation(group.thread_id)).rejects.toThrow(/Unsafe/)
  await expect(session.conversation('../other')).rejects.toThrow(/thread ID/)
  await expect(session.conversations('bad&after=1')).rejects.toThrow(/cursor/)
})

it.each([{ support: false, features: ['receipts'] }, { support: true, features }])(
  'does not expose history to support or legacy sessions ($support)', async options => {
    const calls = await workspace(() => undefined, options)
    expect(screen.queryByRole('button', { name: 'Conversations' })).toBeNull()
    expect(calls.some(c => c.path.startsWith('threads'))).toBe(false)
  })
