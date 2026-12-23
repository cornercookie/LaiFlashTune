// 聽完與略過的判斷（P2-4）。純函式，Shell 每次輪詢與每次手動換歌時呼叫。
// 略過：播不到 30% 就手動換歌。聽完：新的 play_seq 出現而上一首沒有被手動換掉（自然換曲、交叉淡化），
// 或順序模式播到最後（ended）。暫停、拖進度條都不算。
export type Listen = { songId: number; playSeq: number; closed: boolean } | null;

export const SKIP_FRACTION = 0.3;

export function onSnapshot(cur: Listen, s: { kind: string; playSeq: number; songId: number; ended: boolean }): { next: Listen; complete: number | null } {
  if (s.kind === 'radio') return { next: cur ? { ...cur, closed: true } : null, complete: null };
  if (s.kind !== 'file' || s.playSeq <= 0 || !s.songId) return { next: cur, complete: null };
  if (!cur || s.playSeq > cur.playSeq) {
    const complete = cur && !cur.closed && cur.songId > 0 ? cur.songId : null;
    return { next: { songId: s.songId, playSeq: s.playSeq, closed: false }, complete };
  }
  if (s.ended && cur.playSeq === s.playSeq && !cur.closed && cur.songId > 0) {
    return { next: { ...cur, closed: true }, complete: cur.songId };
  }
  return { next: cur, complete: null };
}

export function onManualSwitch(cur: Listen, positionMs: number, durationMs: number): { next: Listen; skip: number | null } {
  if (!cur || cur.closed) return { next: cur, skip: null };
  const skip = cur.songId > 0 && durationMs > 0 && positionMs / durationMs < SKIP_FRACTION ? cur.songId : null;
  return { next: { ...cur, closed: true }, skip };
}
