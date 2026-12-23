/** What Couplet reports when the person leaves it. */
export type Left = { message: string | null; takeBack: string | null; running: number }

/** How a chat that moved into Couplet stands. Undefined when Couplet gave no answer. */
export type Moved = { id: string; isHeld: boolean | undefined }

/** The chat to open again, if any, and what to tell the person. */
export type Outcome = { back: string | null; note: string | undefined }

function stillRunning(n: number): string | undefined {
  if (n === 0) return undefined
  return `${n} ${n === 1 ? 'session keeps' : 'sessions keep'} running. /tabs goes back.`
}

/** Decides what follows when Couplet has closed. `left` is missing when it ended early. */
export function outcome(left: Left | undefined, moved: Moved | undefined): Outcome {
  if (left !== undefined) {
    return { back: left.takeBack, note: left.message ?? stillRunning(left.running) }
  }
  if (moved === undefined || moved.isHeld === false) {
    return { back: moved?.id ?? null, note: 'Couplet ended early. Run couplet in a shell to see why.' }
  }
  // Opening a chat that may still run in Couplet would put two processes on it.
  const note = moved.isHeld
    ? 'This chat is still running in Couplet. /tabs goes back.'
    : 'Couplet does not answer. /resume lists your chat.'
  return { back: null, note }
}
