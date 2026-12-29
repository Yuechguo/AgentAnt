// @vitest-environment jsdom
/// <reference types="vitest/jsdom" />
import { fireEvent, screen } from '@testing-library/dom'
import { afterEach, expect, it, vi } from 'vitest'
import html from '../install/index.html?raw'
import { setupInstallation } from '../src/install'

const release = { os: 'linux', arch: 'x86_64', version: '0.1.0', sha256: 'b'.repeat(64) }
const initialURL = location.href

async function openPage(address: string, body = release) {
  const page = new DOMParser().parseFromString(html, 'text/html').querySelector('main')!
  document.body.replaceChildren(page)
  const fetch = vi.fn(async () => Response.json(body))
  vi.stubGlobal('fetch', fetch)
  await setupInstallation(page, new URL(address))
  return fetch
}

afterEach(() => {
  document.body.replaceChildren()
  jsdom.reconfigure({ url: initialURL })
  vi.unstubAllGlobals()
})

it('offers one English skill, both joining methods and installation steps without JavaScript', () => {
  const doc = new DOMParser().parseFromString(html, 'text/html')
  expect(doc.documentElement.lang).toBe('en')
  expect(html).not.toMatch(/[\u4e00-\u9fff]/)
  const skills = [...doc.querySelectorAll('a[href$="SKILL.md"]')].map(a => a.getAttribute('href'))
  expect(skills).toEqual(['/console/install/skills/agentant/SKILL.md'])
  for (const text of ['agentant discover --all', 'Public', 'Private', '--group-key-file', 'install --runtime']) {
    expect(doc.body.textContent).toContain(text)
  }
})

it('shares only a clean installation URL and pins the selected release without fetching a binary', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText } })
  const fetch = await openPage('https://example.org:8443/console/install/?session=private#draft')
  const base = 'https://example.org:8443/console/install/'
  expect(fetch).toHaveBeenCalledWith('/console/install/release.json', expect.objectContaining({
    credentials: 'omit', mode: 'same-origin', redirect: 'error', referrerPolicy: 'no-referrer',
  }))
  expect(writeText).not.toHaveBeenCalled()
  fireEvent.click(screen.getByText('Copy page link'))
  expect(writeText).toHaveBeenCalledWith(base)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'claude' } })
  fireEvent.click(screen.getByText('Copy for agent'))
  const prompt = writeText.mock.calls[1]![0]
  expect(prompt).toBe(document.getElementById('prompt')!.textContent)
  for (const part of [base, 'claude', 'skills/agentant/SKILL.md', release.sha256, release.version, release.arch]) {
    expect(prompt).toContain(part)
  }
  expect(prompt).not.toMatch(/private|draft|discover|onboard|[\u4e00-\u9fff]/)
  expect(screen.queryByRole('button', { name: 'Copy group query' })).toBeNull()
  expect(fetch).toHaveBeenCalledTimes(1)
})

it('warns about local-only links and leaves selectable text when the clipboard is unavailable', async () => {
  await openPage('http://127.0.0.1:8787/console/install/')
  expect(document.getElementById('loopback')!.hidden).toBe(false)
  fireEvent.click(screen.getByText('Copy local link'))
  await screen.findByText(/Copy the selected text manually/)
  expect(window.getSelection()?.toString()).toBe('http://127.0.0.1:8787/console/install/')
})

it('does not promote an HTTP domain as an installation source', async () => {
  const fetch = await openPage('http://example.org/console/install/')
  expect(fetch).not.toHaveBeenCalled()
  expect(screen.getByText('Copy for agent')).toHaveProperty('disabled', true)
  expect(screen.getByRole('status').textContent).toContain('configured intranet address')
})

it('does not issue a prompt when a client is missing or its metadata is invalid', async () => {
  await openPage('https://example.org/console/install/', { ...release, sha256: 'not-a-valid-pin' })
  expect(screen.getByRole('status').textContent).toContain('Installation is paused')
  expect(screen.getByText('Copy for agent')).toHaveProperty('disabled', true)
  expect(screen.getByText('Copy page link')).toHaveProperty('disabled', true)
})

const origin = 'https://team.example:8443'
const caps = { api_version: '1', features: ['group_key_join'] }

async function intranetPage(config: unknown, site = origin, requests = 3, features: unknown = caps) {
  jsdom.reconfigure({ url: `${site}/console/install/?ignored=private-canary#fragment` })
  const page = new DOMParser().parseFromString(html, 'text/html').querySelector('main')!
  document.body.replaceChildren(page)
  const fetch = vi.fn(async (path: string) => {
    if (path === '/ant/v1/capabilities') return Response.json(features)
    return Response.json(path.endsWith('release.json') ? release : config)
  })
  const copy = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText: copy } })
  vi.stubGlobal('fetch', fetch)
  await setupInstallation(page, new URL(location.href))
  expect(fetch).toHaveBeenCalledWith('/ant/v1/access/config', expect.objectContaining({
    credentials: 'omit', redirect: 'error', cache: 'no-store', mode: 'same-origin', referrerPolicy: 'no-referrer',
  }))
  if (requests === 3) expect(fetch).toHaveBeenCalledWith('/ant/v1/capabilities', expect.objectContaining({
    credentials: 'omit', redirect: 'error', cache: 'no-store', mode: 'same-origin', referrerPolicy: 'no-referrer',
  }))
  expect(fetch).toHaveBeenCalledTimes(requests)
  return copy
}

it.each([origin, 'http://192.168.10.25:8787'])('can copy discovery alone or opt in to install and list on %s', async site => {
  const copy = await intranetPage({ mode: 'intranet', origin: site }, site)
  fireEvent.click(screen.getByText('Copy for agent'))
  expect(copy.mock.calls[0]![0]).not.toMatch(/discover|onboard/)
  fireEvent.click(screen.getByRole('button', { name: 'Copy group query' }))
  const query = copy.mock.calls[1]![0]
  const setting = site.startsWith('https:') ? 'AGENTANT_TRUSTED_ORIGIN' : 'AGENTANT_INTRANET_HTTP_ORIGIN'
  expect(query).toContain(`${setting}=${site} ~/.local/bin/agentant discover --all`)
  expect(query).toContain('public and private')
  expect(query).toContain('contacts and how to join')
  expect(query).not.toMatch(/private-canary|fragment|group_key|group-key|agentant join|onboard|[\u4e00-\u9fff]/)
  const choose = screen.getByRole('checkbox', { name: /List public and private/ })
  fireEvent.click(choose)
  fireEvent.click(screen.getByText('Copy for agent'))
  expect(copy.mock.calls[2]![0]).toContain(query)
  expect(copy.mock.calls[2]![0]).toContain(release.sha256)
  expect(copy.mock.calls[2]![0]).not.toContain('onboard')
  fireEvent.click(choose)
  expect(document.querySelector('#prompt')?.textContent).not.toContain('discover')
  expect(fetch).toHaveBeenCalledTimes(3)
})

it('keeps installation and device requests available when the site has no group directory', async () => {
  const copy = await intranetPage({ mode: 'intranet', origin }, origin, 3, { api_version: '1', features: [] })
  expect(screen.queryByRole('button', { name: 'Copy group query' })).toBeNull()
  expect(screen.getByRole('checkbox')).toHaveProperty('id', 'onboard')
  fireEvent.click(screen.getByText('Copy for agent'))
  expect(copy.mock.calls[0]![0]).not.toContain('discover')
})

it('pins the exact private address for HTTP onboarding without offering legacy or TLS credentials', async () => {
  const site = 'http://192.168.2.3:8787'
  const copy = await intranetPage({ mode: 'intranet', origin: site }, site)
  fireEvent.click(screen.getByRole('checkbox', { name: 'Request a long-term identity' }))
  fireEvent.input(screen.getByLabelText('Agent ID'), { target: { value: 'lee-dev' } })
  fireEvent.click(screen.getByText('Copy for agent'))
  const text = copy.mock.calls[0]![0]
  expect(text).toContain(`AGENTANT_INTRANET_HTTP_ORIGIN=${site} ~/.local/bin/agentant onboard --agent lee-dev`)
  expect(text).toContain('Confirm this HTTP site and digest')
  expect(text).not.toMatch(/AGENTANT_TRUSTED_ORIGIN|AGENTANT_TOKEN|private-canary|fragment|[\u4e00-\u9fff]/)
  fireEvent.click(screen.getByText('Copy page link'))
  expect(copy.mock.calls[1]![0]).toBe(`${site}/console/install/`)
})

it('selects the LAN installation instructions when private HTTP has no clipboard API', async () => {
  const site = 'http://10.1.2.3:9090'
  await intranetPage({ mode: 'intranet', origin: site }, site)
  vi.stubGlobal('navigator', {})
  fireEvent.click(screen.getByText('Copy for agent'))
  await screen.findByText(/Copy the selected text manually/)
  expect(window.getSelection()?.toString()).toContain(`${site}/console/install/`)
  expect(document.getElementById('loopback')!.hidden).toBe(true)
  fireEvent.click(screen.getByText('Copy group query'))
  expect(window.getSelection()?.toString()).toContain('agentant discover --all')
})

it('does not distribute a client over HTTP if the server advertises a different origin', async () => {
  await intranetPage({ mode: 'intranet', origin }, 'http://172.20.0.2:8787', 1)
  expect(screen.getByText('Copy for agent')).toHaveProperty('disabled', true)
  expect(screen.queryByRole('checkbox')).toBeNull()
})

it('offers onboarding only after opt-in and copies only safe single-word arguments, never personalized URLs', async () => {
  const copy = await intranetPage({ mode: 'intranet', origin })
  const prompt = screen.getByText('Copy for agent')
  fireEvent.click(prompt)
  expect(copy.mock.calls[0]![0]).not.toContain('onboard')
  const choose = screen.getByRole('checkbox', { name: 'Request a long-term identity' })
  fireEvent.click(choose)
  const agent = screen.getByLabelText('Agent ID')
  for (const value of [';', 'bad value', '-arg', 'a$(pwd)', '..']) {
    fireEvent.input(agent, { target: { value } })
    expect(prompt).toHaveProperty('disabled', true)
    expect(document.querySelector('#prompt')?.textContent).not.toContain('onboard')
  }
  fireEvent.input(agent, { target: { value: 'lee-dev' } })
  fireEvent.click(prompt)
  const instructions = copy.mock.calls[1]![0]
  expect(instructions).toContain(`AGENTANT_TRUSTED_ORIGIN=${origin} ~/.local/bin/agentant onboard --agent lee-dev --group mlse-team --device desk`)
  expect(instructions).toContain(`${origin}/console/`)
  expect(instructions).toContain('user_code')
  expect(instructions).toContain('--start-only')
  expect(instructions).toContain('onboard --resume')
  expect(instructions).not.toMatch(/private-canary|fragment|password|Bearer|[\u4e00-\u9fff]/)
  fireEvent.input(screen.getByLabelText('Group ID'), { target: { value: 'ops' } })
  fireEvent.input(screen.getByLabelText('Device ID'), { target: { value: 'laptop' } })
  fireEvent.click(prompt)
  expect(copy.mock.calls[2]![0]).toContain('--group ops --device laptop')
  fireEvent.click(screen.getByText('Copy page link'))
  expect(copy.mock.calls[3]![0]).toBe(`${origin}/console/install/`)
  fireEvent.click(choose)
  expect(document.querySelector('#prompt')?.textContent).not.toContain('onboard')
})

it.each([{ mode: 'intranet', origin: 'https://team.example' }, { mode: 'enterprise', origin }])(
  'keeps installation-only for $mode without a matching intranet origin', async config => {
    const copy = await intranetPage(config, origin, 2)
    expect(screen.queryByRole('checkbox')).toBeNull()
    fireEvent.click(screen.getByText('Copy for agent'))
    expect(copy.mock.calls[0]![0]).not.toContain('onboard')
  },
)
