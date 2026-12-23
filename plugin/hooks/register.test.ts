import type { On } from 'claude-code'
import { expect, mock, test } from 'claude-code/testing'

import { outcome } from './outcome.ts'

const VERSION = 'couplet 0.1.0 for Claude Code\n'
const CHAT = '11111111-1111-4111-8111-111111111111'
const LEFT = { message: null, takeBack: null, running: 0 }

const ran = (stdout: string, exitCode = 0) => ({
  value: { exitCode, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false },
})

/** A chat with one message that cannot be swapped out, and a stand-in for Couplet. */
function world(on: On, answers: Record<string, string | number>) {
  const seen = { ran: [] as string[], loads: 0 }
  mock.env(on, { HOME: '/home/me' })
  const clock = mock.clock(on)
  on('session.id', () => ({ value: CHAT }))
  on('session.messages', () => ({ value: [{ role: 'user', text: 'hello', toolUses: [] }] }) as never)
  on('session.load', () => {
    seen.loads++
    return { skip: 'a turn is running' }
  })
  on('ui.toast', () => ({ value: undefined }))
  on('process.run', (_, e) => {
    const [, first = ''] = e.argv
    if (first === '--version') return ran(VERSION)
    seen.ran.push(e.argv.slice(1).join(' '))
    const answer = answers[first] ?? 0
    return typeof answer === 'number' ? ran('', answer) : ran(answer)
  })
  return { seen, clock }
}

test('a program of another make called couplet is not run', async ($, on) => {
  mock.env(on, { HOME: '/home/me' })
  const seen: string[] = []
  on('process.run', (_, e) => {
    seen.push(e.argv.join(' '))
    return ran('couplet 0.60.0\n')
  })
  const { text } = await $.command.run({ command: 'tabs', args: '' })
  expect(text).toMatch(/not installed/)
  expect(seen.every(line => line.endsWith('--version'))).toBe(true)
})

test('in a pane, the command leaves Couplet', async ($, on) => {
  mock.env(on, { HOME: '/home/me', COUPLET_SESSION: 'abc' })
  const seen: string[] = []
  on('process.run', (_, e) => {
    seen.push(e.argv.join(' '))
    return ran(VERSION)
  })
  const { text } = await $.command.run({ command: 'tabs', args: '' })
  expect(text).toBe('Leaving Couplet')
  expect(seen.at(-1)).toBe('couplet leave')
})

test('a chat that is not saved stays', async ($, on) => {
  const { seen, clock } = world(on, { 'can-move': 1, left: JSON.stringify(LEFT) })
  await $.command.run({ command: 'tabs', args: 'work' })
  await clock.advance(20)
  expect(seen.loads).toBe(0)
  expect(seen.ran[1]).toMatch(/^--from-claude \S+ --keep work$/)
})

test('a busy chat stays', async ($, on) => {
  const { seen, clock } = world(on, { left: JSON.stringify(LEFT) })
  await $.command.run({ command: 'tabs', args: '' })
  await clock.advance(20)
  expect(seen.loads).toBe(1)
  expect(seen.ran[1]).toMatch(/ --keep$/)
})

test('leaving opens the chat Couplet hands back', () => {
  const { back, note } = outcome({ ...LEFT, takeBack: 'other', running: 2 }, undefined)
  expect(back).toBe('other')
  expect(note).toBe('2 sessions keep running. /tabs goes back.')
  expect(outcome(LEFT, undefined)).toEqual({ back: null, note: undefined })
})

test('a chat that may still run in Couplet is not opened a second time', () => {
  expect(outcome(undefined, { id: CHAT, isHeld: true }).back).toBe(null)
  expect(outcome(undefined, { id: CHAT, isHeld: undefined }).back).toBe(null)
})

test('a chat comes back when Couplet ended without it', () => {
  expect(outcome(undefined, { id: CHAT, isHeld: false }).back).toBe(CHAT)
})
