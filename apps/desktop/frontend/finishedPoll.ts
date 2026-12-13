type FinishedPoll<T> = {
  finished: T[];
  finishedThrough: number;
  finishedGap: boolean;
};

/** Apply only completions the receiver has yet to acknowledge. */
export function readFinishedPoll<T extends { sequence: number }>(after: number | null, view: FinishedPoll<T>) {
  const previous = after ?? 0;
  return {
    finished: view.finished.filter((entry) => entry.sequence > previous),
    through: Math.max(previous, view.finishedThrough),
    gap: view.finishedGap && view.finishedThrough > previous,
  };
}
