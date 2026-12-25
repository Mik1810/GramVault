import type { Finished } from './live';

/**
 * The "checkpoint now" button: running while one is asked for, and the error
 * of the latest answer only, so that a success clears an earlier failure.
 * `results` are newest first.
 */
export function checkpointButton(busy: string | null, checkpointing: boolean | undefined, results: readonly Finished[]) {
  const answered = results.find((item) => item.command === 'create_checkpoint');
  return {
    making: busy === 'create_checkpoint' || !!checkpointing,
    failed: answered && !answered.ok ? answered : undefined,
  };
}
