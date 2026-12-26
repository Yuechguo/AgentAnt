import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, vi } from 'vitest'
import capabilities from '../../../contracts/examples/capabilities.json'
import inbox from '../../../contracts/examples/inbox.json'
import { App } from '../src/App'

export const row = inbox.deliveries[0]!
export const empty = { ...inbox, deliveries: [], next_cursor: null }
export const pin = { source_id: 'git-methods', asset_id: 'warmup', version: 'b'.repeat(40) }
export const hit = { ...pin, kind: 'method', digest: 'd'.repeat(64), locator: 'methods/warmup.md' }
export const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }))
export const fill = (label: string | RegExp, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } })
export const expand = (text: string) => fireEvent.click(screen.getByText(text, { selector: 'summary' }))
export function proof() {
  click('Owner proof')
  fill('Owner login token', 'synthetic-owner')
  click('Attach proof')
}

type Call = {
  path: string
  method: string
  body: unknown
  headers: Headers
  signal?: AbortSignal | null
}
type Options = { group?: string; agent?: string; features?: string[]; support?: boolean }
const unexpected: string[] = []

export async function workspace(handler: (call: Call) => Response | Promise<Response> | undefined, {
  group = 'pd-routing', agent = 'cache-b', features = capabilities.features, support = false,
}: Options = {}) {
  const calls: Call[] = []
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const base = `/ant/v1/groups/${group}/`
    const path = url.startsWith(base) ? url.slice(base.length) : url.replace(/^\/ant\/v1\//, '/')
    const call = { path, method: init.method ?? 'GET', headers: new Headers(init.headers),
      body: init.body ? JSON.parse(String(init.body)) : undefined, signal: init.signal }
    calls.push(call)
    if (path === '/capabilities') return Response.json({ ...capabilities, features, event_schema_versions: [] })
    if (path === '/me/groups') return Response.json({ groups: [{ group_id: group, agent_id: agent, membership_epoch: 1 }] })
    const response = handler(call)
    if (response !== undefined) return response
    if (group !== 'fde-support' && !support) {
      if (path === 'inbox') return Response.json(empty)
      if (path === 'members') return Response.json({ members: [{ agent_id: 'route-a' }, { agent_id: 'cache-b' }] })
    }
    unexpected.push(`${call.method} ${path}`)
    return new Response(null, { status: 404 })
  })
  render(<App />)
  if (support) fireEvent.click(screen.getByLabelText(/isolated FDE/))
  fill('Temporary bearer token', 'synthetic-session')
  click('Connect')
  await screen.findByRole('heading', { level: 1, name: agent })
  return calls
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  expect(unexpected.splice(0)).toEqual([])
})
