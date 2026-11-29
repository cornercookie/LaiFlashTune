// 待播重送的純函式判斷（不 import React／Tauri，可獨立以 node 測試）。
//
// token 在整個工作階段內單調遞增：清空待播只清「已要求」狀態，不回頭重算。
// epoch 用來區分引擎主動清除下一首的事件；已確認過的 epoch 不再重送。

export interface PendingNextRequest {
  songId: number;
  token: number;
  fromQueue?: boolean;
}

export function allocateToken(lastIssued: number, resumeToken: number): number {
  return Math.max(lastIssued, resumeToken) + 1;
}

export interface TrackChangeInput {
  kind: string;
  songId: number | null;
  activeId: number | null;
  playSeq: number | null;
  lastPlaySeq: number | null;
  nowToken: number;
  manualLoadToken: number | null;
  loadedToken: number;
}

// 換歌分支的單一判斷。手動點播時 activeRef 已先設為新歌，不能只靠 song_id 不同判斷，
// 因此手動載入以 now_token 配對；load_at 開檔前就提交身分，所以還要等 loaded_token
// 確認音源已成功安裝，失敗時不得當成成功換歌。兩種情況都要求新的 play_seq。
export function shouldHandleTrackChange(input: TrackChangeInput): boolean {
  if (input.kind === 'radio') return false;
  if (input.playSeq == null || input.playSeq === input.lastPlaySeq) return false;
  const auto = input.songId != null && input.songId !== 0 && input.songId !== input.activeId;
  const manual = input.manualLoadToken != null
    && input.nowToken === input.manualLoadToken
    && input.loadedToken === input.manualLoadToken;
  return auto || manual;
}

export function shouldResend(
  snapshotEpoch: number,
  ackedEpoch: number | null,
  pending: PendingNextRequest | null,
): boolean {
  return pending != null && snapshotEpoch !== ackedEpoch;
}

export type ResendResult = 'skipped' | 'sent' | 'stale';

export interface ResendPendingDeps {
  snapshotEpoch: number;
  getAckedEpoch(): number | null;
  setAckedEpoch(e: number): void;
  getPending(): PendingNextRequest | null;
  findPath(songId: number): string | null;
  setNext(path: string, songId: number, token: number): Promise<void>;
}

// 重送的寫回點：以 captured pending 送出，await 後再核對 pending 是否仍是同一筆。
// 手動載入／新排入會換掉 pending，這時既不寫回也不確認 epoch，讓下一次輪詢能重新判斷。
export async function resendPendingIfNeeded(deps: ResendPendingDeps): Promise<ResendResult> {
  const pending = deps.getPending();
  if (!shouldResend(deps.snapshotEpoch, deps.getAckedEpoch(), pending)) return 'skipped';
  // shouldResend 已排除 null，這裡再取一次讓 TypeScript 縮窄型別。
  if (!pending) return 'skipped';
  const path = deps.findPath(pending.songId);
  if (!path) {
    deps.setAckedEpoch(deps.snapshotEpoch);
    return 'skipped';
  }
  try {
    await deps.setNext(path, pending.songId, pending.token);
  } catch {
    // 與原本 playerSetNext(...).catch(() => {}) 相同：送出失敗也視為已送出。
  }
  const current = deps.getPending();
  if (!current || current.songId !== pending.songId || current.token !== pending.token) return 'stale';
  deps.setAckedEpoch(deps.snapshotEpoch);
  return 'sent';
}

export type EnqueueCommitResult = 'committed' | 'stale' | 'superseded';

export interface CommitEnqueueDeps {
  /** 換歌分支進入時取樣的世代，不在本函式內部重新取樣。 */
  generation: number;
  getGeneration(): number;
  setNext(): Promise<void>;
  commit(): void;
}

// enqueueNext 的送出與寫回點：世代由呼叫端在換歌分支一開始取樣，期待播期間若有手動載入，
// 世代會改變，此時既不送出也不把舊待播／epoch 寫回，讓下一次輪詢重新判斷。
export async function commitEnqueueIfCurrent(deps: CommitEnqueueDeps): Promise<EnqueueCommitResult> {
  if (deps.getGeneration() !== deps.generation) return 'superseded';
  try {
    await deps.setNext();
  } catch {
    // 與原本 playerSetNext(...).catch(() => {}) 相同：送出失敗也照既有語意處理。
  }
  if (deps.getGeneration() !== deps.generation) return 'stale';
  deps.commit();
  return 'committed';
}
