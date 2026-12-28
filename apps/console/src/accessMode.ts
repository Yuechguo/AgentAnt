// The advertised origin is an assertion about this page, never a destination
// for a request or a redirect.
export type AccessMode = 'legacy' | 'mismatch' | { origin: string }

export function isLoopback(page: URL) {
  return ['localhost', '127.0.0.1', '[::1]'].includes(page.hostname)
}

// URL has already normalized the IPv4 address and validated the port.
// No DNS lookup, query parameter or advertised redirect can opt a site in.
export function isIntranetHttp(page: URL) {
  return page.protocol === 'http:' && Number(page.port) >= 1024 &&
    /^(?:127\.0\.0\.1|(?:10\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])|192\.168)(?:\.\d{1,3}){2})$/.test(page.hostname)
}

export function atOrigin(origin: string) {
  const page = new URL(location.href)
  return (page.protocol === 'https:' || isIntranetHttp(page)) &&
    page.origin === origin && !page.username && !page.password
}

export function initialMode(): AccessMode | undefined {
  const page = new URL(location.href)
  if (page.protocol === 'https:' || isIntranetHttp(page)) return undefined
  return page.protocol === 'http:' && isLoopback(page) ? 'legacy' : 'mismatch'
}

export async function accessMode(stop?: AbortSignal): Promise<AccessMode> {
  const initial = initialMode()
  if (initial) return initial
  // A remote HTTP server must positively identify itself as this intranet.
  // Never fall back to asking for a sandbox bearer on a LAN connection.
  const fallback = location.protocol === 'https:' || isLoopback(new URL(location.href)) ? 'legacy' : 'mismatch'
  try {
    const timeout = AbortSignal.timeout(8000)
    const signal = stop ? AbortSignal.any([stop, timeout]) : timeout
    const response = await fetch('/ant/v1/access/config', {
      method: 'GET', credentials: 'omit', mode: 'same-origin', redirect: 'error',
      cache: 'no-store', referrerPolicy: 'no-referrer', signal,
    })
    if (response.status !== 200) return fallback
    const config = await response.json() as { mode?: unknown; origin?: unknown }
    signal.throwIfAborted()
    if (config?.mode !== 'intranet') return fallback
    return typeof config.origin === 'string' && atOrigin(config.origin) ? { origin: config.origin } : 'mismatch'
  } catch {
    // Older proxies and standalone distribution sites don't offer access APIs.
    return fallback
  }
}
