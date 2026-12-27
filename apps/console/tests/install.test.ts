// @vitest-environment jsdom
import { fireEvent, screen } from '@testing-library/dom'
import { afterEach, expect, it, vi } from 'vitest'
import html from '../install/index.html?raw'
import { setupInstallation } from '../src/install'

const release = { os: 'linux', arch: 'x86_64', version: '0.1.0', sha256: 'b'.repeat(64) }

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

it('does not promote remote HTTP as an installation source', async () => {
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
