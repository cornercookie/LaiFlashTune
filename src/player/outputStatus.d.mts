import type { OutputMode, OutputFormat, OutputStatus } from '../types';

export const modeLabel: Record<OutputMode, string>;
export const initialOutput: OutputStatus;
export function latestOutput(current: OutputStatus, next: OutputStatus): OutputStatus;
export function summarizeOutput(output: OutputStatus, pending?: boolean): {
  mode: string; shortFormat: string; issue: string; bitPerfect: boolean;
};
export function formatDetails(format: OutputFormat | null): string;
