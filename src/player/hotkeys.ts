// 快捷鍵（P2-6）的按鍵表與純函式。按鍵字串格式跟 Rust `hotkeys.rs` 相同：
// `Ctrl+Alt+Shift+Win+<KeyboardEvent.code>`，修飾鍵順序固定。
export const ACTIONS: { key: string; label: string }[] = [
  { key: 'play_pause', label: '播放／暫停' },
  { key: 'stop', label: '停止' },
  { key: 'prev', label: '上一首' },
  { key: 'next', label: '下一首' },
  { key: 'volume_up', label: '音量加' },
  { key: 'volume_down', label: '音量減' },
  { key: 'mute', label: '靜音' },
  { key: 'seek_forward', label: '快轉' },
  { key: 'seek_back', label: '倒退' },
  { key: 'cycle_mode', label: '切換播放模式' },
  { key: 'add_bookmark', label: '加書籤' },
  { key: 'rate_1', label: '評 1 星' },
  { key: 'rate_2', label: '評 2 星' },
  { key: 'rate_3', label: '評 3 星' },
  { key: 'rate_4', label: '評 4 星' },
  { key: 'rate_5', label: '評 5 星' },
  { key: 'toggle_eq', label: '開關等化器' },
  { key: 'toggle_mini', label: '開關迷你模式' },
  { key: 'show_hide', label: '顯示或隱藏視窗' },
];

export type Scope = 'local' | 'global';
export interface Hotkeys {
  local: Record<string, string>;
  global: Record<string, string>;
  /** 快轉、倒退的秒數。 */
  seekSeconds: number;
}

/** 改版前寫死的快捷鍵變成預設值；全域預設全部不綁。 */
export const DEFAULT_HOTKEYS: Hotkeys = {
  local: { play_pause: 'Space', next: 'Alt+ArrowRight', prev: 'Alt+ArrowLeft' },
  global: {},
  seekSeconds: 5,
};

/** 不能改的本機按鍵：Enter 播放選取的歌、Delete 從歌單移除、Ctrl+F 篩選。 */
export const FIXED_LOCAL: Record<string, string> = { Enter: '播放選取的歌', Delete: '從歌單移除', 'Ctrl+KeyF': '篩選' };

const MOD_CODES = new Set(['ControlLeft', 'ControlRight', 'AltLeft', 'AltRight', 'ShiftLeft', 'ShiftRight', 'MetaLeft', 'MetaRight', 'OSLeft', 'OSRight']);

/** 從鍵盤事件組出按鍵字串；只按了修飾鍵時回傳 null。 */
export function comboFromEvent(e: { code: string; ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean }): string | null {
  if (!e.code || MOD_CODES.has(e.code)) return null;
  const parts: string[] = [];
  if (e.ctrlKey) parts.push('Ctrl');
  if (e.altKey) parts.push('Alt');
  if (e.shiftKey) parts.push('Shift');
  if (e.metaKey) parts.push('Win');
  parts.push(e.code);
  return parts.join('+');
}

export function isMediaKey(combo: string): boolean {
  const key = combo.split('+').pop() || '';
  return key.startsWith('Media') || key.startsWith('AudioVolume') || key.startsWith('Launch');
}

/** 全域快捷鍵要有 Ctrl、Alt 或 Win（F 鍵除外），跟 Rust `parse_global` 同規則。 */
export function globalComboProblem(combo: string): string | null {
  if (isMediaKey(combo)) return '媒體鍵交給系統媒體控制處理，不能設成快捷鍵';
  const parts = combo.split('+');
  const key = parts[parts.length - 1];
  const mods = parts.slice(0, -1);
  if (!mods.some((m) => m === 'Ctrl' || m === 'Alt' || m === 'Win') && !/^F([1-9]|1\d|2[0-4])$/.test(key)) {
    return '全域快捷鍵要加上 Ctrl、Alt 或 Win，不然會吃掉其他程式的打字';
  }
  return null;
}

const ACTION_SET = new Set(ACTIONS.map((a) => a.key));

export function parseHotkeys(raw: string | null | undefined): Hotkeys {
  const base: Hotkeys = { local: { ...DEFAULT_HOTKEYS.local }, global: {}, seekSeconds: DEFAULT_HOTKEYS.seekSeconds };
  if (!raw) return base;
  let data: unknown;
  try { data = JSON.parse(raw); } catch { return base; }
  if (!data || typeof data !== 'object') return base;
  const obj = data as Record<string, unknown>;
  const pick = (v: unknown): Record<string, string> => {
    const out: Record<string, string> = {};
    if (v && typeof v === 'object') {
      for (const [k, c] of Object.entries(v as Record<string, unknown>)) {
        if (ACTION_SET.has(k) && typeof c === 'string' && c.length > 0 && c.length <= 64 && !isMediaKey(c)) out[k] = c;
      }
    }
    return out;
  };
  const seek = typeof obj.seekSeconds === 'number' && Number.isFinite(obj.seekSeconds) ? Math.min(600, Math.max(1, Math.round(obj.seekSeconds))) : base.seekSeconds;
  return { local: 'local' in obj ? pick(obj.local) : base.local, global: pick(obj.global), seekSeconds: seek };
}

/** 本機按鍵 → 動作。 */
export function actionFor(map: Record<string, string>, combo: string): string | null {
  for (const [action, c] of Object.entries(map)) if (c === combo) return action;
  return null;
}

/**
 * 衝突：同一個範圍裡兩個動作用同一個按鍵、本機按鍵撞到固定按鍵、全域按鍵跟本機按鍵一樣（視窗在前景時會觸發兩次）。
 * 回傳 `${scope}:${action}` → 說明。
 */
export function findConflicts(h: Hotkeys): Record<string, string> {
  const out: Record<string, string> = {};
  const label = (a: string) => ACTIONS.find((x) => x.key === a)?.label ?? a;
  for (const scope of ['local', 'global'] as Scope[]) {
    const seen = new Map<string, string>();
    for (const [action, combo] of Object.entries(h[scope])) {
      const prev = seen.get(combo);
      if (prev) {
        out[`${scope}:${action}`] = `跟「${label(prev)}」用同一個按鍵`;
        out[`${scope}:${prev}`] = `跟「${label(action)}」用同一個按鍵`;
      } else seen.set(combo, action);
      if (scope === 'local' && FIXED_LOCAL[combo]) out[`local:${action}`] = `${combo} 固定用來「${FIXED_LOCAL[combo]}」`;
      if (scope === 'global') {
        const local = actionFor(h.local, combo);
        if (local) out[`global:${action}`] = `跟本機的「${label(local)}」同一個按鍵`;
        const problem = globalComboProblem(combo);
        if (problem) out[`global:${action}`] = problem;
      }
    }
  }
  return out;
}

/** 顯示用：`Ctrl+Alt+KeyP` → `Ctrl + Alt + P`。 */
export function prettyCombo(combo: string): string {
  return combo.split('+').map((p) => p.replace(/^Key/, '').replace(/^Digit/, '').replace(/^Arrow/, '方向 ').replace(/^Numpad/, '數字鍵 ')).join(' + ');
}

/** 交給 Rust 註冊的全域清單。 */
export function globalBindings(h: Hotkeys): { action: string; combo: string }[] {
  return Object.entries(h.global).map(([action, combo]) => ({ action, combo }));
}
