/** 峰值保持：新的值比較高就跟上，否則每格掉 `fall`（P3-5）。長度不同時從新的開始。 */
export function decayPeaks(prev: number[], levels: number[], fall: number): number[] {
  if (prev.length !== levels.length) return levels.slice();
  return levels.map((v, i) => Math.max(v, (prev[i] ?? 0) - fall));
}
