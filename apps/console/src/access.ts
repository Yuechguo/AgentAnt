import * as v from 'valibot'
import { atOrigin } from './accessMode.ts'
import { checkVersion, connect, operationKey, ProxyError, rateGuard, referrerOptions, segment } from './api.ts'
import { accessPolicy, directory, policyInput, policyResult, supportGroup,
  type AccessPolicy, type GroupCard, type PolicyInput } from './groupProtocol.ts'
import { capabilities, identifier, positive, validIdentifier } from './protocol.ts'

const token = v.pipe(v.string(), v.regex(/^[\x21-\x7e]{1,256}$/))
const role = v.picklist(['owner', 'member'])
const target = { group_id: identifier, agent_id: identifier }
const binding = v.object({ ...target, membership_epoch: positive })
const login = v.object({
  status: v.literal('logged_in'), login_id: identifier, workspace_id: identifier,
  owner_id: identifier, device_id: identifier, expires_at: positive, token,
})
const device = { ...target, device_id: identifier, session_id: identifier, expires_at: positive }
const activeDevice = v.object({
  ...device,
  listener: v.optional(v.object({ approval_id: identifier, from_agent_id: identifier, max_replies_per_hour: positive })),
})
export type ActiveDevice = v.InferOutput<typeof activeDevice>
const grant = v.object({ ...target, grant_id: identifier, expires_at: positive })
const review = v.object({
  ...target, device_id: identifier, user_code: v.pipe(v.string(), v.regex(/^[A-F0-9]{12}$/)),
  registered: v.boolean(), expires_at: positive, action: v.picklist(['connect', 'bind', 'accept', 'request', 'create']),
})
const memberships = v.object({
  groups: v.array(binding), memberships: v.array(v.object({ group_id: identifier, role })),
})
const invitations = v.object({
  invitations: v.array(v.object({ invitation_id: identifier, group_id: identifier, invited_by: identifier })),
})
const team = v.object({
  members: v.array(v.object({ owner_id: identifier, role, agents: v.array(identifier) })),
  requests: v.array(v.object({ request_id: identifier, owner_id: identifier, agent_id: identifier })),
})

export type Review = v.InferOutput<typeof review>
export type Binding = v.InferOutput<typeof binding>
export type Owner = ReturnType<typeof ownerClient>
export type Directory = Awaited<ReturnType<Owner['directory']>>
export type MailSession = Awaited<ReturnType<Owner['openMail']>>
export type LoginMode = 'login' | 'register'

export function expired(seconds: number) {
  return seconds * 1000 <= Date.now()
}

function validId(id: string) {
  if (!validIdentifier(id)) throw new ProxyError('Enter a valid ID (1–128 characters).', 400)
  return id
}

function checkOwner(id: string) {
  if (!/^[a-z][a-z0-9_-]{2,47}$/.test(id)) {
    throw new ProxyError('Use 3–48 lowercase letters, digits, underscores or hyphens. Start with a letter.', 400)
  }
}

// Don't display even a server-provided "safe" message on credential routes.
const errors: Record<number, string> = {
  400: 'Check the IDs and required fields.',
  401: 'Sign-in failed. Check your owner ID and password.',
  403: 'You do not have permission for this action.',
  404: 'Not found or no longer available. Check the ID or refresh your account.',
  409: 'This ID may be taken or access may have changed. Refresh before continuing.',
  410: 'This request has expired. Start a new one.',
  412: 'The access policy changed. Review the refreshed policy and confirm again.',
  429: 'Too many requests. Wait before trying again.',
}

function reflects(value: unknown, secret: string): boolean {
  if (typeof value === 'string') return value.includes(secret)
  return !!value && typeof value === 'object' && Object.values(value).some(item => reflects(item, secret))
}

type Auth = { token: string; expires_at: number; denied: () => void }

function transport(origin: string, lifetime: AbortSignal, auth?: Auth) {
  const cooldown = rateGuard()
  async function request<S extends v.GenericSchema>(method: 'GET' | 'POST' | 'DELETE', path: string,
    schema: S, body?: object, stop?: AbortSignal, version?: number): Promise<v.InferOutput<S>> {
    const signals = [lifetime, AbortSignal.timeout(15_000)]
    if (stop) signals.push(stop)
    const signal = AbortSignal.any(signals)
    signal.throwIfAborted()
    if (!atOrigin(origin)) throw new ProxyError('Use the configured intranet console.', 403)
    cooldown()
    const headers = new Headers({ Accept: 'application/json' })
    if (auth) {
      if (expired(auth.expires_at)) {
        auth.denied()
        throw new ProxyError('Your login expired.', 401)
      }
      headers.set('Authorization', `Bearer ${auth.token}`)
    }
    if (method !== 'GET') {
      if (body !== undefined) headers.set('Content-Type', 'application/json')
      headers.set('Idempotency-Key', operationKey())
      if (version !== undefined) headers.set('If-Match', `"${version}"`)
    }
    const response = await fetch(`/ant/v1${path}`, {
      method, headers, body: JSON.stringify(body), signal, mode: 'same-origin',
      credentials: 'omit', redirect: 'error', cache: 'no-store', ...referrerOptions(method),
    })
    signal.throwIfAborted()
    if (!response.ok) {
      cooldown(response)
      if (response.status === 401) auth?.denied()
      throw new ProxyError(errors[response.status] ?? `The server returned HTTP ${response.status}.`, response.status)
    }
    const status = method === 'POST' && path !== '/access/review' ? 201 : 200
    if (response.status !== status) throw new ProxyError('Unexpected server response.')
    const result = v.safeParse(schema, await response.json())
    signal.throwIfAborted()
    if (!result.success || (auth && reflects(result.output, auth.token))) {
      throw new ProxyError('Could not verify the server response.')
    }
    return result.output
  }
  return {
    get: <S extends v.GenericSchema>(path: string, schema: S, stop: AbortSignal) =>
      request('GET', path, schema, undefined, stop),
    post: <S extends v.GenericSchema>(path: string, body: object, schema: S) => request('POST', path, schema, body),
    remove: (path: string, status: string) => request('DELETE', path, v.object({ status: v.literal(status) }), {}),
    conditional: <S extends v.GenericSchema>(method: 'POST' | 'DELETE', path: string, version: number,
      schema: S, body?: object) => request(method, path, schema, body, undefined, version),
  }
}

// The same anonymous client serves the landing page and the signed-in directory.
// Never reuse a login or Workbench transport for either of these reads.
export async function intranetFeatures(origin: string, stop: AbortSignal) {
  const anonymous = transport(origin, stop)
  const caps = await anonymous.get('/capabilities', capabilities, stop)
  checkVersion(caps)
  const site = caps.features.includes('group_key_join') ? {
    origin, caps,
    async groups(signal: AbortSignal) {
      const cards = new Map<string, GroupCard>()
      let after: string | null = null
      do {
        const path: string = `/access/groups${after ? `?after=${segment(after)}` : ''}`
        const page = await anonymous.get(path, directory, signal)
        for (const card of page.groups) {
          if (cards.has(card.group_id) || supportGroup(card.group_id)) {
            throw new ProxyError('The directory changed. Refresh before joining.')
          }
          cards.set(card.group_id, card)
        }
        after = page.next_cursor
        if (after && after !== page.groups.at(-1)?.group_id) throw new ProxyError('Invalid directory cursor.')
      } while (after)
      return [...cards.values()]
    },
  } : undefined
  return { site, history: caps.features.includes('conversation_history') }
}

export type GroupSite = NonNullable<Awaited<ReturnType<typeof intranetFeatures>>['site']>

export async function authenticate(origin: string, mode: LoginMode, owner_id: string, password: string,
  device_id: string, lifetime: AbortSignal, denied: () => void) {
  checkOwner(owner_id)
  validId(device_id)
  const length = new TextEncoder().encode(password).length
  if (!password.trim() || length < 12 || length > 128) throw new ProxyError('Use a password of 12–128 UTF-8 bytes.', 400)
  const { token, ...account } = await transport(origin, lifetime).post(`/access/${mode}`, {
    owner_id, password, device_id,
  }, login)
  if (account.owner_id !== owner_id || account.device_id !== device_id || expired(account.expires_at) ||
      reflects(account, token) || reflects(account, password)) {
    throw new ProxyError('Could not verify the login. Sign in again.')
  }
  return ownerClient(origin, lifetime, account, token, denied)
}

// Components receive capabilities, not bearer strings. In particular an Agent
// session does not inherit Owner authorization when the Workbench opens.
function ownerClient(origin: string, lifetime: AbortSignal, account: Omit<v.InferOutput<typeof login>, 'token'>,
  proof: string, denied: () => void) {
  const { get, post, remove, conditional } = transport(origin, lifetime, { token: proof, expires_at: account.expires_at, denied })
  return {
    account, lifetime,
    logout: () => remove(`/logins/${segment(account.login_id)}`, 'logged_out'),
    groupAccess(site: GroupSite, group: string) {
      if (site.origin !== origin || !site.caps.features.includes('group_key_join') || supportGroup(group)) {
        throw new ProxyError('Quick joining is unavailable for this group.', 403)
      }
      const path = `/groups/${segment(group)}`
      async function update(current: AccessPolicy, change: PolicyInput | { revoke_all: boolean }) {
        const rotate = 'revoke_all' in change
        if (current.group_id !== group || (!rotate && !v.is(policyInput, change))) {
          throw new ProxyError('Check this group’s access settings.', 400)
        }
        const result = await conditional('POST', `${path}/${rotate ? 'group-key/rotate' : 'access-policy'}`,
          current.version, policyResult, change)
        const mode = rotate ? current.mode : change.mode
        if (result.group_id !== group || result.mode !== mode || result.version <= current.version ||
            (result.group_key && (mode !== 'private' || (!rotate && current.mode === mode)))) {
          throw new ProxyError('Could not verify the new policy. Refresh and check the current key generation.')
        }
        return result
      }
      return {
        async read(stop: AbortSignal) {
          const policy = await get(`${path}/access-policy`, accessPolicy, stop)
          if (policy.group_id !== group) throw new ProxyError('The policy does not match this group.')
          return policy
        },
        update,
        remove: (version: number, id: string) => conditional('DELETE', `${path}/participants/${segment(id)}`,
          version, v.strictObject({ status: v.literal('removed') })),
      }
    },
    async directory(stop: AbortSignal) {
      const [mine, { agents }, pending] = await Promise.all([
        get('/me/groups', memberships, stop),
        get('/me/agents', v.object({ agents: v.array(v.object({ agent_id: identifier })) }), stop),
        get('/me/invitations', invitations, stop),
      ])
      return { ...mine, ...pending, agents: agents.map(a => a.agent_id) }
    },
    async review(user_code: string) {
      if (!/^[A-F0-9]{12}$/.test(user_code)) throw new ProxyError('Enter the 12 hexadecimal characters from your CLI.', 400)
      const result = await post('/access/review', { user_code }, review)
      if (result.user_code !== user_code) throw new ProxyError('The code changed. Review it again.', 409)
      if (expired(result.expires_at)) throw new ProxyError('The code expired. Request a new code.', 410)
      return result
    },
    decide(request: Review, approve: boolean, ttl_seconds: 3600 | 604800) {
      if (expired(request.expires_at)) throw new ProxyError('The code expired. Request a new code.', 410)
      if (approve && request.action === 'create') throw new ProxyError('Create the group and review again.', 409)
      return post('/access/decide', { user_code: request.user_code, action: request.action, approve, ttl_seconds },
        v.object({ status: approve ? v.picklist(['approved', 'waiting_for_group']) : v.literal('denied') }))
    },
    registerAgent: (agent_id: string) => post('/agents', { agent_id: validId(agent_id) },
      v.object({ status: v.literal('registered'), agent_id: v.literal(agent_id) })),
    createGroup: (group_id: string) => post('/groups', { group_id: validId(group_id) },
      v.object({ status: v.literal('created'), group_id: v.literal(group_id) })),
    invite(group: string, user_id: string) {
      checkOwner(user_id)
      return post(`/groups/${segment(group)}/invitations`, { user_id },
        v.object({ status: v.literal('invited'), group_id: v.literal(group), user_id: v.literal(user_id) }))
    },
    join: (group: string, agent_id: string, invitation_id?: string) =>
      post(`/groups/${segment(group)}/join`, { agent_id: validId(agent_id), invitation_id },
        v.object({ status: v.literal('joined'), group_id: v.literal(group), agent_id: v.literal(agent_id) })),
    apply: (group: string, agent_id: string) => post(`/me/team/${segment(group)}/apply`, { agent_id: validId(agent_id) },
      v.object({ status: v.literal('pending'), request_id: identifier })),
    leave: (group: string) => post(`/me/team/${segment(group)}/leave`, {}, v.object({ status: v.literal('left') })),
    team: (group: string, stop: AbortSignal) => get(`/me/team/${segment(group)}`, team, stop),
    reviewApplication: (group: string, request_id: string, approve: boolean) =>
      post(`/me/team/${segment(group)}/review`, { request_id, approve },
        v.object({ status: v.literal(approve ? 'joined' : 'denied') })),
    removeMember: (group: string, user: string) => remove(`/groups/${segment(group)}/members/${segment(user)}`, 'removed'),
    disableAgent: (group: string, agent: string) => remove(`/groups/${segment(group)}/agents/${segment(agent)}`, 'disabled'),
    grants: (stop: AbortSignal) => get('/me/group-grants', v.object({ grants: v.array(grant) }), stop),
    async grant(agent_id: string, group_id: string, ttl_seconds: number) {
      if (!Number.isInteger(ttl_seconds) || ttl_seconds < 60 || ttl_seconds > 86400) {
        throw new ProxyError('Grant duration must be 60–86,400 seconds.', 400)
      }
      const result = await post('/me/group-grants', {
        agent_id: validId(agent_id), group_id: validId(group_id), ttl_seconds,
      }, grant)
      if (result.group_id !== group_id || result.agent_id !== agent_id) throw new ProxyError('The grant target changed.')
      return result
    },
    revokeGrant: (id: string) => remove(`/me/group-grants/${segment(id)}`, 'revoked'),
    devices: (stop: AbortSignal) => get('/me/devices', v.object({ devices: v.array(activeDevice) }), stop),
    revokeDevice: (id: string) => remove(`/sessions/${segment(id)}`, 'revoked'),
    allowListener(session_id: string, from_agent_id: string, request: string, answer: string, max_replies_per_hour: number) {
      const literal = (s: string) => s.trim().length > 0 && !s.includes('\0') && new TextEncoder().encode(s).length <= 1024
      if (!literal(request) || !literal(answer) || !Number.isInteger(max_replies_per_hour) ||
          max_replies_per_hour < 1 || max_replies_per_hour > 100) {
        throw new ProxyError('Use nonempty text up to 1,024 UTF-8 bytes each and a limit of 1–100 replies.', 400)
      }
      return post('/me/listeners', { session_id, from_agent_id: validId(from_agent_id), request, answer, max_replies_per_hour },
        v.object({ status: v.literal('approved'), approval_id: identifier }))
    },
    stopListener: (id: string) => remove(`/me/listeners/${segment(id)}`, 'notify_only'),
    async openMail(selected: Binding, revoked: () => void) {
      const { agent_id, group_id, membership_epoch } = selected
      const { device_id } = account
      const issued = await post('/sessions', { group_id, agent_id, device_id },
        v.object({ ...device, status: v.literal('issued'), membership_epoch: positive, token }))
      const stop = new AbortController()
      const signal = AbortSignal.any([lifetime, stop.signal])
      try {
        if (issued.device_id !== device_id || issued.agent_id !== agent_id || issued.group_id !== group_id ||
            issued.membership_epoch !== membership_epoch || expired(issued.expires_at)) throw new ProxyError('Session changed.')
        const session = await connect(issued.token, signal, () => {
          stop.abort()
          revoked()
        }, fetch, false, origin)
        signal.throwIfAborted()
        const bound = session.binding
        if (bound.group_id !== group_id || bound.agent_id !== agent_id ||
            bound.membership_epoch !== membership_epoch || expired(issued.expires_at)) throw new ProxyError('Binding changed.')
        return {
          session, session_id: issued.session_id, expires_at: issued.expires_at,
          close: () => stop.abort(), attachOwner: () => session.setOwner(proof),
        }
      } catch {
        stop.abort()
        throw new ProxyError('Could not verify the new session. Sign out to revoke sessions issued under this login.')
      }
    },
  }
}
