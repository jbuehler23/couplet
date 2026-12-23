import type { EngineInterface, Register } from 'claude-code'

import { outcome, type Left } from './outcome.ts'

const LAUNCH_MS = 4000

async function findProgram($: EngineInterface): Promise<string | undefined> {
  const home = (await $.env.get('HOME')) ?? ''
  for (const program of ['couplet', `${home}/.cargo/bin/couplet`, `${home}/.local/bin/couplet`]) {
    try {
      const { stdout } = await $.process.run([program, '--version'], { timeoutMs: 5000 })
      // Other programs share the name.
      if (/^couplet \S+ for Claude Code/.test(stdout)) return program
    } catch {}
  }
  return undefined
}

/** Empties this window so the chat can go on in Couplet. Returns why it could not. */
async function moveOut(
  $: EngineInterface,
  program: string,
  id: string,
): Promise<string | undefined> {
  const { exitCode } = await $.process.run([program, 'can-move', id])
  if (exitCode !== 0) return 'This chat is not saved, so it stays here'
  try {
    const { skip } = await $.session.load({ messages: [] })
    return skip === undefined ? undefined : 'This chat stays here'
  } catch {
    return 'This chat is busy, so it stays here'
  }
}

/** Whether a chat is running in Couplet. Undefined when Couplet gave no answer. */
async function isHeld(
  $: EngineInterface,
  program: string,
  id: string,
): Promise<boolean | undefined> {
  try {
    const { exitCode, stdout } = await $.process.run([program, 'holds', id])
    return exitCode === 0 ? stdout.trim() !== 'no' : undefined
  } catch {
    return undefined
  }
}

async function takeBack($: EngineInterface, id: string): Promise<string | undefined> {
  const failed = 'Could not bring the chat back. /resume lists it.'
  try {
    const { skip } = await $.session.load({ id })
    return skip === undefined ? undefined : failed
  } catch {
    return failed
  }
}

/** Moves this chat into Couplet, shows Couplet, and takes a chat back afterwards. */
async function open($: EngineInterface, program: string, args: string[]): Promise<void> {
  const id = await $.session.id()
  const isEmpty = (await $.session.messages()).length === 0
  const stays = isEmpty ? undefined : await moveOut($, program, id)
  const hasMoved = !isEmpty && stays === undefined
  if (stays !== undefined) $.ui.toast(stays)

  const token = `${id}-${Date.now()}`
  const chat = hasMoved ? ['--adopt', id] : isEmpty ? [] : ['--keep']
  let left: Left | undefined
  try {
    const argv = [program, '--from-claude', token, ...chat, ...args]
    const { exitCode } = await $.process.run(argv, { terminal: true })
    if (exitCode === 0) {
      const { stdout } = await $.process.run([program, 'left', token])
      left = JSON.parse(stdout)
    }
  } catch {}

  const moved =
    hasMoved && left === undefined ? { id, isHeld: await isHeld($, program, id) } : undefined
  const { back, note } = outcome(left, moved)
  const problem = back === null ? undefined : await takeBack($, back)
  const text = problem ?? note
  if (text !== undefined) $.ui.toast(text)
}

export const register: Register = on => {
  let startedAt = 0

  on('session.start', async ($, e, next) => {
    startedAt = Date.now()
    await $.command.register({
      name: 'tabs',
      description: 'Open Couplet: tabs, split panes and saved spaces',
      argumentHint: '[space]',
      isTerminalOnly: true,
    })
    return next(e)
  })

  on('command.run', { command: 'tabs' }, async ($, e) => {
    const program = await findProgram($)
    if (program === undefined) {
      return { text: 'The Couplet program is not installed. In its folder, run: cargo install --path .' }
    }
    if ((await $.env.get('COUPLET_SESSION')) !== undefined) {
      await $.process.run([program, 'leave'])
      return { text: 'Leaving Couplet' }
    }
    const args = e.args.split(/\s+/).filter(Boolean)
    // The chat cannot be swapped while this command holds it.
    $.clock.after(10, () => open($, program, args))
    return { text: 'Opening Couplet' }
  })

  // `claude tabs` starts Claude with the prompt "tabs".
  on('prompt.submit', async ($, e, next) => {
    const isLaunch = e.text.trim() === 'tabs' && Date.now() - startedAt < LAUNCH_MS
    if (!isLaunch || e.origin.kind !== 'composer') return next(e)
    if ((await $.env.get('COUPLET_SESSION')) !== undefined) return next(e)
    const program = await findProgram($)
    if (program === undefined) {
      return { drop: 'The Couplet program is not installed. In its folder, run: cargo install --path .' }
    }
    $.clock.after(10, async () => {
      const { exitCode } = await $.process.run([program], { terminal: true })
      if (exitCode === 0) await $.command.run({ command: 'exit', args: '' })
      else $.ui.toast('Couplet ended early. Run couplet in a shell to see why.')
    })
    return { drop: 'Opening Couplet' }
  }).catch(($, e, next) => next(e))
}
