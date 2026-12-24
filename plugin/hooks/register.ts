import type { EngineInterface, Register } from 'claude-code'

import { outcome, type Left } from './outcome.ts'

const LAUNCH_MS = 4000
const NOT_INSTALLED =
  'The couplet program is not installed. Run: cargo install --git https://github.com/jbuehler23/couplet'

async function findProgram($: EngineInterface): Promise<string | undefined> {
  const home = (await $.env.get('HOME')) ?? ''
  for (const program of ['couplet', `${home}/.cargo/bin/couplet`, `${home}/.local/bin/couplet`]) {
    try {
      const { stdout } = await $.process.run([program, '--version'], { timeoutMs: 5000 })
      // Other programs are called couplet too.
      if (/^couplet \S+ for Claude Code/.test(stdout)) return program
    } catch {}
  }
  return undefined
}

/** Returns why the chat can't move, if it can't. */
async function moveOut(
  $: EngineInterface,
  program: string,
  id: string,
): Promise<string | undefined> {
  const { exitCode } = await $.process.run([program, 'can-move', id])
  if (exitCode !== 0) return "This chat isn't saved, so it stays here"
  try {
    const { skip } = await $.session.load({ messages: [] })
    return skip === undefined ? undefined : 'This chat stays here'
  } catch {
    return 'This chat is busy, so it stays here'
  }
}

/** Undefined when Couplet didn't answer. */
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
  const failed = "Couldn't bring the chat back. You can find it in /resume."
  try {
    const { skip } = await $.session.load({ id })
    return skip === undefined ? undefined : failed
  } catch {
    return failed
  }
}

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
      description: 'Open Couplet, with tabs and split panes for your sessions',
      argumentHint: '[space]',
      isTerminalOnly: true,
    })
    return next(e)
  })

  on('command.run', { command: 'tabs' }, async ($, e) => {
    const program = await findProgram($)
    if (program === undefined) {
      return { text: NOT_INSTALLED }
    }
    if ((await $.env.get('COUPLET_SESSION')) !== undefined) {
      await $.process.run([program, 'leave'])
      return { text: 'Leaving Couplet' }
    }
    const args = e.args.split(/\s+/).filter(Boolean)
    // The chat can't be swapped until this command returns.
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
      return { drop: NOT_INSTALLED }
    }
    $.clock.after(10, async () => {
      const { exitCode } = await $.process.run([program], { terminal: true })
      if (exitCode === 0) await $.command.run({ command: 'exit', args: '' })
      else $.ui.toast('Couplet exited early. Run couplet in a shell to see why.')
    })
    return { drop: 'Opening Couplet' }
  }).catch(($, e, next) => next(e))
}
