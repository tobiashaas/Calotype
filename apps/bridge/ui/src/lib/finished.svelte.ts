// Shoots finished while the window runs. A stand-in until the Bridge keeps "fertig" with date
// and profile in its `shoots` table (ADR 014, S2) — then this goes and the Shoot carries it.

export interface Finished {
  profileName: string;
  version: number;
  learned: number;
}

export const finishedShoots = $state<Record<string, Finished>>({});
