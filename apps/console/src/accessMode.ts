// The advertised origin is an assertion about this page, never a destination
// for a request or a redirect.
export type AccessMode = 'legacy' | 'mismatch' | { origin: string }

export function atOrigin(origin: string) {
  const page = new URL(location.href)
  return page.protocol === 'https:' && page.origin === origin && !page.username && !page.password
}

export async function accessMode(stop?: AbortSignal): Promise<AccessMode> {
  if (location.protocol !== 'https:') return 'legacy'
  try {
    const timeout = AbortSignal.timeout(8000)
    const signal = stop ? AbortSignal.any([stop, timeout]) : timeout
    const response = await fetch('/ant/v1/access/config', {
      method: 'GET', credentials: 'omit', mode: 'same-origin', redirect: 'error',
      cache: 'no-store', referrerPolicy: 'no-referrer', signal,
    })
    if (response.status !== 200) return 'legacy'
    const config = await response.json() as { mode?: unknown; origin?: unknown }
    signal.throwIfAborted()
    if (config?.mode !== 'intranet') return 'legacy'
    return typeof config.origin === 'string' && atOrigin(config.origin) ? { origin: config.origin } : 'mismatch'
  } catch {
    // Older proxies and standalone distribution sites don't offer access APIs.
    return 'legacy'
  }
}
