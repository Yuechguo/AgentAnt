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

it('shares only a clean installation URL and pins the selected release without fetching a binary', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText } })
  const fetch = await openPage('https://example.org:8443/console/install/?session=private#draft')
  const base = 'https://example.org:8443/console/install/'
  expect(fetch).toHaveBeenCalledWith('/console/install/release.json', expect.objectContaining({
    credentials: 'omit', mode: 'same-origin', redirect: 'error', referrerPolicy: 'no-referrer',
  }))
  expect(writeText).not.toHaveBeenCalled()
  fireEvent.click(screen.getByText('复制页面链接'))
  expect(writeText).toHaveBeenCalledWith(base)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'claude' } })
  fireEvent.click(screen.getByText('复制给 Agent'))
  const prompt = writeText.mock.calls[1]![0]
  expect(prompt).toBe(document.getElementById('prompt')!.textContent)
  for (const part of [base, 'claude', 'skills/agentant-install/SKILL.md', release.sha256, release.version, release.arch]) {
    expect(prompt).toContain(part)
  }
  expect(prompt).not.toMatch(/private|draft/)
  expect(fetch).toHaveBeenCalledTimes(1)
})

it('warns about local-only links and leaves selectable text when the clipboard is unavailable', async () => {
  await openPage('http://127.0.0.1:8787/console/install/')
  expect(document.getElementById('loopback')!.hidden).toBe(false)
  fireEvent.click(screen.getByText('复制本机链接'))
  await screen.findByText(/手动复制选中的文字/)
  expect(window.getSelection()?.toString()).toBe('http://127.0.0.1:8787/console/install/')
})

it('does not promote an HTTP domain as an installation source', async () => {
  const fetch = await openPage('http://example.org/console/install/')
  expect(fetch).not.toHaveBeenCalled()
  expect(screen.getByText('复制给 Agent')).toHaveProperty('disabled', true)
})

it('does not issue a prompt when a client is missing or its metadata is invalid', async () => {
  await openPage('https://example.org/console/install/', { ...release, sha256: 'not-a-valid-pin' })
  expect(screen.getByRole('status').textContent).toContain('已暂停分发')
  expect(screen.getByText('复制给 Agent')).toHaveProperty('disabled', true)
  expect(screen.getByText('复制页面链接')).toHaveProperty('disabled', true)
})

const origin = 'https://team.example:8443'

async function intranetPage(config: unknown, site = origin, requests = 2) {
  jsdom.reconfigure({ url: `${site}/console/install/?ignored=private#fragment` })
  const page = new DOMParser().parseFromString(html, 'text/html').querySelector('main')!
  document.body.replaceChildren(page)
  const fetch = vi.fn(async (path: string) => Response.json(path.endsWith('release.json') ? release : config))
  const copy = vi.fn().mockResolvedValue(undefined)
  vi.stubGlobal('navigator', { clipboard: { writeText: copy } })
  vi.stubGlobal('fetch', fetch)
  await setupInstallation(page, new URL(location.href))
  expect(fetch).toHaveBeenCalledWith('/ant/v1/access/config', expect.objectContaining({
    credentials: 'omit', redirect: 'error', cache: 'no-store', mode: 'same-origin', referrerPolicy: 'no-referrer',
  }))
  expect(fetch).toHaveBeenCalledTimes(requests)
  return copy
}

it('pins the exact private address for HTTP onboarding without offering legacy or TLS credentials', async () => {
  const site = 'http://192.168.2.3:8787'
  const copy = await intranetPage({ mode: 'intranet', origin: site }, site)
  fireEvent.click(screen.getByRole('checkbox'))
  fireEvent.input(screen.getByLabelText('Agent ID'), { target: { value: 'lee-dev' } })
  fireEvent.click(screen.getByText('复制给 Agent'))
  const text = copy.mock.calls[0]![0]
  expect(text).toContain(`AGENTANT_INTRANET_HTTP_ORIGIN=${site} ~/.local/bin/agentant onboard --agent lee-dev`)
  expect(text).not.toMatch(/AGENTANT_TRUSTED_ORIGIN|AGENTANT_TOKEN|private|fragment/)
  fireEvent.click(screen.getByText('复制页面链接'))
  expect(copy.mock.calls[1]![0]).toBe(`${site}/console/install/`)
})

it('selects the LAN installation instructions when private HTTP has no clipboard API', async () => {
  const site = 'http://10.1.2.3:9090'
  await intranetPage({ mode: 'intranet', origin: site }, site)
  vi.stubGlobal('navigator', {})
  fireEvent.click(screen.getByText('复制给 Agent'))
  await screen.findByText(/手动复制选中的文字/)
  expect(window.getSelection()?.toString()).toContain(`${site}/console/install/`)
  expect(document.getElementById('loopback')!.hidden).toBe(true)
})

it('does not distribute a client over HTTP if the server advertises a different origin', async () => {
  await intranetPage({ mode: 'intranet', origin }, 'http://172.20.0.2:8787', 1)
  expect(screen.getByText('复制给 Agent')).toHaveProperty('disabled', true)
  expect(screen.queryByRole('checkbox')).toBeNull()
})

it('offers onboarding only after opt-in and copies only safe single-word arguments, never personalized URLs', async () => {
  const copy = await intranetPage({ mode: 'intranet', origin })
  const prompt = screen.getByText('复制给 Agent')
  fireEvent.click(prompt)
  expect(copy.mock.calls[0]![0]).not.toContain('onboard')
  const choose = screen.getByRole('checkbox')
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
  expect(instructions).not.toMatch(/private|fragment|password|Bearer/)
  fireEvent.input(screen.getByLabelText('组名'), { target: { value: 'ops' } })
  fireEvent.input(screen.getByLabelText('设备名'), { target: { value: 'laptop' } })
  fireEvent.click(prompt)
  expect(copy.mock.calls[2]![0]).toContain('--group ops --device laptop')
  fireEvent.click(screen.getByText('复制页面链接'))
  expect(copy.mock.calls[3]![0]).toBe(`${origin}/console/install/`)
  fireEvent.click(choose)
  expect(document.querySelector('#prompt')?.textContent).not.toContain('onboard')
})

it.each([{ mode: 'intranet', origin: 'https://team.example' }, { mode: 'enterprise', origin }])(
  'keeps installation-only for $mode without a matching intranet origin', async config => {
    const copy = await intranetPage(config)
    expect(screen.queryByRole('checkbox')).toBeNull()
    fireEvent.click(screen.getByText('复制给 Agent'))
    expect(copy.mock.calls[0]![0]).not.toContain('onboard')
  },
)
