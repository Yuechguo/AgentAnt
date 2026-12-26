import { expect, it, vi } from 'vitest'
import { connect } from '../src/api'
import question from '../../../contracts/examples/send.json'

it('loads a CLI question, consumes the event backlog and replies through a second proxy', async () => {
  const origin = process.env.ANTCOLONY_LAB_ORIGIN
  const token = process.env.ANTCOLONY_LAB_TOKEN
  if (!origin || !/^http:\/\/127\.0\.0\.1:\d+$/.test(origin) || !token) {
    throw new Error('Run via make test-integration with disposable test identities.')
  }
  // Node has no document base URL. Supply only that part; use real fetch,
  // headers, streaming response and the same decoders as the console.
  const transport = globalThis.fetch
  vi.stubGlobal('fetch', (path: string, init?: RequestInit) => {
    const url = new URL(path, origin)
    if (url.origin !== origin || !url.pathname.startsWith('/ant/v1/')) throw new Error('Unexpected origin')
    return transport(url, init)
  })
  const lifetime = new AbortController()
  try {
    const session = await connect(token, lifetime.signal, () => lifetime.abort())
    expect(session.binding.agent_id).toBe(question.target.id)
    const messages = await session.inbox()
    expect(messages).toHaveLength(1)
    const [message] = messages
    if (!message) throw new Error('Question not delivered')
    expect(message.body).toBe(question.body)
    expect(await session.members()).toContain(message.from_agent_id)

    const stream = new AbortController()
    const ids = new Set<string>()
    try {
      await session.events(stream.signal, undefined, () => {}, id => {
        ids.add(id)
        if (ids.size === 2) stream.abort()
      })
    } catch (error) {
      if (!stream.signal.aborted || !(error instanceof Error && error.name === 'AbortError')) throw error
    }
    expect(ids.size).toBe(2)
    const key = crypto.randomUUID()
    const reply = await session.send({
      key,
      message: {
        type: 'answer',
        target: { kind: 'agent', id: message.from_agent_id },
        body: 'Align the time windows first. The request sets still need to be verified.',
        reply_to: message.message_id,
      },
    })
    expect(reply?.thread_id).toBe(message.thread_id)
    expect(await session.resolve(key)).toEqual(reply)
  } finally {
    lifetime.abort()
    vi.unstubAllGlobals()
  }
})
