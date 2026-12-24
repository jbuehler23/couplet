export type Left = { message: string | null; takeBack: string | null; running: number }

/** `isHeld` is undefined when Couplet didn't answer. */
export type Moved = { id: string; isHeld: boolean | undefined }

export type Outcome = { back: string | null; note: string | undefined }

function stillRunning(n: number): string | undefined {
  if (n === 0) return undefined
  return `${n} ${n === 1 ? 'session is' : 'sessions are'} still running. Type /tabs to go back.`
}

/** `left` is missing when Couplet exited early. */
export function outcome(left: Left | undefined, moved: Moved | undefined): Outcome {
  if (left !== undefined) {
    return { back: left.takeBack, note: left.message ?? stillRunning(left.running) }
  }
  if (moved === undefined || moved.isHeld === false) {
    return { back: moved?.id ?? null, note: 'Couplet exited early. Run couplet in a shell to see why.' }
  }
  // Couplet may still be running this chat, so don't open it twice.
  const note = moved.isHeld
    ? 'This chat is still running in Couplet. Type /tabs to go back.'
    : "Couplet isn't responding. You can find your chat in /resume."
  return { back: null, note }
}
