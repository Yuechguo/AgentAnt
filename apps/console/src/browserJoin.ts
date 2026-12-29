import * as v from 'valibot'
import type { GroupSite } from './access.ts'
import { atOrigin } from './accessMode.ts'
import { connect, operationKey, ProxyError, rateGuard, referrerOptions, segment, uncertain } from './api.ts'
import { groupKey, participant, profile, supportGroup, type GroupCard, type Participant, type Profile } from './groupProtocol.ts'

const utf8 = new TextEncoder()
const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
const base64 = (bytes: ArrayBuffer) => btoa(String.fromCharCode(...new Uint8Array(bytes)))
const digest = (text: string) => crypto.subtle.digest('SHA-256', utf8.encode(text))

export function browserCandidate(site: GroupSite) {
  // Even a loopback HTTP page with a secure context must use the CLI.
  return site.origin.startsWith('https://') && atOrigin(site.origin) && site.caps.features.includes('group_key_join') &&
    globalThis.isSecureContext !== false && !!globalThis.crypto?.subtle
}

// The private key is non-exportable. Only the fixed mail and access clients
// below receive this transport, never a token or a raw signing primitive.
async function signer(site: GroupSite) {
  if (!browserCandidate(site)) throw new ProxyError('Use the CLI to join from this site.', 403)
  const pair = await crypto.subtle.generateKey('Ed25519', false, ['sign', 'verify'])
  const raw = await crypto.subtle.exportKey('raw', pair.publicKey)
  const publicKey = base64(raw)
  const keyid = hex(new Uint8Array(await crypto.subtle.digest('SHA-256', raw)))
  const cooldown = rateGuard()
  async function send(path: string, init: RequestInit) {
    const method = init.method ?? 'GET'
    const uri = site.origin + path
    const headers = new Headers(init.headers)
    if (!browserCandidate(site) || !path.startsWith('/ant/v1/') || new URL(uri).href !== uri ||
        headers.has('Authorization') || headers.has('X-Owner-Authorization') || headers.has('Cookie') ||
        (init.body !== undefined && typeof init.body !== 'string')) throw new ProxyError('Invalid signed request.', 400)
    init.signal?.throwIfAborted()
    cooldown()
    headers.set('AgentAnt-Public-Key', publicKey)
    if (init.body !== undefined) headers.set('Content-Digest', `sha-256=:${base64(await digest(init.body))}:`)
    const fields = ['agentant-public-key', 'content-digest', 'idempotency-key', 'if-match', 'last-event-id']
      .filter(field => headers.has(field))
    const created = Math.floor(Date.now() / 1000)
    const nonce = hex(crypto.getRandomValues(new Uint8Array(16)))
    const components = ['@method', '@target-uri', ...fields].map(field => `"${field}"`).join(' ')
    const params = `(${components});created=${created};expires=${created + 60};nonce="${nonce}";keyid="${keyid}";alg="ed25519"`
    const base = [`"@method": ${method}`, `"@target-uri": ${uri}`,
      ...fields.map(field => `"${field}": ${headers.get(field)}`), `"@signature-params": ${params}`].join('\n')
    const signature = await crypto.subtle.sign('Ed25519', pair.privateKey, utf8.encode(base))
    headers.set('Signature-Input', `sig1=${params}`)
    headers.set('Signature', `sig1=:${base64(signature)}:`)
    init.signal?.throwIfAborted()
    const response = await fetch(path, {
      ...init, method, headers, credentials: 'omit', mode: 'same-origin', redirect: 'error', cache: 'no-store',
      ...referrerOptions(method),
    })
    init.signal?.throwIfAborted()
    cooldown(response)
    return response
  }
  return { publicKey, send }
}

type Signer = Awaited<ReturnType<typeof signer>>
const errors: Record<number, string> = {
  400: 'Check the required fields and your device clock.',
  401: 'No active temporary identity was confirmed.',
  403: 'Join denied. Check access with the group owner.',
  404: 'This group is no longer available.',
  409: 'Joining may be paused or full. Refresh the directory to check.',
}

async function access<S extends v.GenericSchema>(client: Signer, stop: AbortSignal, schema: S,
  join?: { group: string; body: string; key: string }, leaveKey?: string): Promise<v.InferOutput<S>> {
  const method = join ? 'POST' : leaveKey ? 'DELETE' : 'GET'
  const path = join ? `groups/${segment(join.group)}/join` : 'participant'
  const headers = new Headers({ Accept: 'application/json' })
  if (join) headers.set('Content-Type', 'application/json')
  const key = join?.key ?? leaveKey
  if (key) headers.set('Idempotency-Key', key)
  const signal = AbortSignal.any([stop, AbortSignal.timeout(15_000)])
  const response = await client.send(`/ant/v1/access/${path}`, { method, signal, headers, body: join?.body })
  // Never display server text or an exception containing the submitted key.
  if (!response.ok) throw new ProxyError(errors[response.status] ?? `HTTP ${response.status}.`, response.status)
  if (response.status !== (join ? 201 : 200)) throw new ProxyError('Unexpected status.')
  const result = v.safeParse(schema, await response.json())
  signal.throwIfAborted()
  if (!result.success) throw new ProxyError('Could not verify the temporary identity response.')
  return result.output
}

async function activate(site: GroupSite, client: Signer, identity: Participant) {
  const lifetime = new AbortController()
  const close = () => lifetime.abort()
  const session = await connect({ origin: site.origin, caps: site.caps, participant: identity, send: client.send },
    lifetime.signal, close)
  const leaveKey = operationKey()
  return {
    identity, session, close,
    async leave() {
      try {
        await access(client, lifetime.signal, v.strictObject({ status: v.literal('left') }), undefined, leaveKey)
        return true
      } catch (error) {
        if (uncertain(error)) {
          try {
            await access(client, lifetime.signal, participant)
          } catch (check) {
            if (check instanceof ProxyError && check.status === 401) return false
          }
        }
        if (error instanceof ProxyError && error.status === 401) return false
        throw error
      }
    },
  }
}
export type BrowserGuest = Awaited<ReturnType<typeof activate>>

// One independent key pair and one business key per join. An ambiguous write
// retains only its digest; retrying a private join needs fresh local input.
export async function prepareBrowserJoin(site: GroupSite, group: GroupCard) {
  if (group.state !== 'open' || supportGroup(group.group_id)) throw new ProxyError('Joining unavailable.', 409)
  const client = await signer(site)
  const key = operationKey()
  let pending: string | undefined

  async function verify(who: Profile, stop: AbortSignal, body?: string) {
    const result = await access(client, stop, participant, body ? { group: group.group_id, body, key } : undefined)
    if (result.group_id !== group.group_id || result.name !== who.name || result.description !== who.description ||
        result.expires_at <= result.joined_at || result.expires_at * 1000 <= Date.now()) {
      throw new ProxyError('The identity does not match this join.')
    }
    return activate(site, client, result)
  }

  return {
    get pending() { return !!pending },
    check: (who: Profile, stop: AbortSignal) => verify(who, stop),
    async submit(who: Profile, secret: string, stop: AbortSignal) {
      if (!v.is(profile, who)) throw new ProxyError('Check the name and description.', 400)
      const group_key = group.mode === 'public' ? group.group_key : secret
      if (!v.is(groupKey, group_key)) throw new ProxyError(errors[403]!, 403)
      if (group.mode === 'private' && (who.name.includes(group_key) || who.description.includes(group_key))) {
        throw new ProxyError('Never include a group-key in a public profile.', 400)
      }
      const body = JSON.stringify({ ...who, public_key: client.publicKey, group_key })
      const hash = base64(await digest(body))
      if (pending) {
        if (hash !== pending) throw new ProxyError('Retry with the original join details.', 409)
        try {
          return await verify(who, stop)
        } catch (error) {
          if (!(error instanceof ProxyError && error.status === 401)) throw error
        }
      }
      try {
        return await verify(who, stop, body)
      } catch (error) {
        stop.throwIfAborted()
        if (!uncertain(error)) throw error
        pending = hash
        return verify(who, stop)
      }
    },
  }
}
