/** 與 src-tauri/src/eq.rs 的 EQ_HZ 相同。改段數時兩邊一起改。 */
export const EQ_HZ = [31, 43, 63, 87, 125, 175, 250, 350, 500, 700, 1000, 1400, 2000, 2800, 4000, 5600, 8000, 11200, 16000, 22000];
export const EQ_LABELS = ['31', '43', '63', '87', '125', '175', '250', '350', '500', '700', '1K', '1.4K', '2K', '2.8K', '4K', '5.6K', '8K', '11K', '16K', '22K'];
export const EQ_BANDS = EQ_HZ.length;
export const EQ_LIMIT = 15;

/** 段可用條件，與 eq.rs 的 USABLE_RATIO／band_usable 相同：中心頻率嚴格小於 0.48 × 實際 EQ 取樣率。 */
export const EQ_USABLE_RATIO = 0.48;
/** 預覽曲線的頻率軸上限，與 eq.rs 的 PREVIEW_MAX_HZ 相同。 */
export const EQ_AXIS_MAX_HZ = 24000;
/** 預覽命令接受的取樣率範圍，與 eq.rs 的 PREVIEW_MIN_RATE_HZ／PREVIEW_MAX_RATE_HZ 相同。 */
export const EQ_RATE_MIN_HZ = 8000;
export const EQ_RATE_MAX_HZ = 384000;
/** 快照沒有 EQ 取樣率（尚未播放）時，只用於畫面顯示的取樣率（本地路徑的預設率）；絕不送進 DSP。 */
export const EQ_DISPLAY_FALLBACK_HZ = 48000;

/** 舊版 10 段的中心頻率，用來把舊工作階段與舊預設換算成 20 段。 */
const OLD_HZ = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
/** 舊版 18 段的中心頻率。新表中與其相同的頻點直接取值，不經內插。 */
const OLD18_HZ = [31, 63, 87, 125, 175, 250, 350, 500, 700, 1000, 1400, 2000, 2800, 4000, 5600, 8000, 11200, 16000];

/** 該中心頻率在此 EQ 取樣率下是否可用（與後端 band_usable 同一規則）。 */
export function bandUsable(hz: number, sampleRate: number): boolean {
  return hz < sampleRate * EQ_USABLE_RATIO;
}

/** 各段在此取樣率下的可用遮罩。只用於畫面，不改寫任何增益。 */
export function usableMask(sampleRate: number): boolean[] {
  return EQ_HZ.map((hz) => bandUsable(hz, sampleRate));
}

/** 快照的 EQ 取樣率（可能為 null）→ 畫面與預覽用的取樣率。null 或超出範圍時以 48 kHz 顯示。 */
export function effectiveEqRate(snapshotRate: number | null | undefined): number {
  return typeof snapshotRate === 'number' && Number.isInteger(snapshotRate)
    && snapshotRate >= EQ_RATE_MIN_HZ && snapshotRate <= EQ_RATE_MAX_HZ
    ? snapshotRate : EQ_DISPLAY_FALLBACK_HZ;
}

/** Hz → 「44.1 kHz」這類顯示文字。 */
export function formatKhz(hz: number): string {
  return `${Math.round(hz / 100) / 10} kHz`;
}

/** 依對數頻率在 (fromHz, values) 之間內插出 toHz 各點；超出兩端取端點值。 */
function logInterp(fromHz: number[], values: number[], toHz: number[]): number[] {
  return toHz.map((f) => {
    if (f <= fromHz[0]) return values[0];
    if (f >= fromHz[fromHz.length - 1]) return values[values.length - 1];
    let i = 0;
    while (fromHz[i + 1] < f) i += 1;
    const t = Math.log(f / fromHz[i]) / Math.log(fromHz[i + 1] / fromHz[i]);
    return clampDb(values[i] + (values[i + 1] - values[i]) * t);
  });
}

/** 參考播放器 式綁定：播到這個檔案／專輯／曲風時自動套用這個預設。 */
export type PresetBind = { kind: 'file' | 'album' | 'genre'; value: string };
export type EqPreset = { name: string; bands: number[]; preamp?: number; bind?: PresetBind };

export function parseBind(raw: unknown): PresetBind | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const r = raw as Record<string, unknown>;
  if ((r.kind === 'file' || r.kind === 'album' || r.kind === 'genre') && typeof r.value === 'string' && r.value.trim()) {
    return { kind: r.kind, value: r.value };
  }
  return undefined;
}

export function clampDb(n: unknown): number {
  const v = Number(n);
  if (!Number.isFinite(v)) return 0;
  return Math.round(Math.min(EQ_LIMIT, Math.max(-EQ_LIMIT, v)) * 10) / 10;
}

export function flatBands(): number[] {
  return Array(EQ_BANDS).fill(0);
}

/**
 * 20 段直接夾範圍；舊 18 段的 18 個頻點原值保留、43 Hz 在 31 與 63 Hz 間依對數頻率內插、
 * 22 kHz 延續 16 kHz；更舊的 10 段依對數頻率內插成 20 段；其他長度視為壞資料。
 * 只在記憶體換算，不寫回；停用段（例如 44.1k 下的 22 kHz）的值照樣保留。
 */
export function migrateBands(raw: unknown): number[] | null {
  if (!Array.isArray(raw)) return null;
  if (raw.length === EQ_BANDS) return raw.map(clampDb);
  if (raw.length === OLD18_HZ.length) {
    const old = raw.map(clampDb);
    return EQ_HZ.map((f) => {
      const k = OLD18_HZ.indexOf(f);
      return k >= 0 ? old[k] : logInterp(OLD18_HZ, old, [f])[0];
    });
  }
  if (raw.length !== OLD_HZ.length) return null;
  return logInterp(OLD_HZ, raw.map(clampDb), EQ_HZ);
}

export function parsePresets(raw: string | null | undefined): EqPreset[] {
  let value: unknown;
  try {
    value = JSON.parse(raw || '[]');
  } catch {
    return [];
  }
  if (!Array.isArray(value)) return [];
  const out: EqPreset[] = [];
  for (const row of value) {
    if (!row || typeof row !== 'object') continue;
    const r = row as Record<string, unknown>;
    const name = typeof r.name === 'string' ? r.name.trim() : '';
    const bands = migrateBands(r.bands);
    if (!name || !bands || out.some((p) => p.name === name)) continue;
    const preset: EqPreset = { name, bands };
    if (typeof r.preamp === 'number' && Number.isFinite(r.preamp)) preset.preamp = clampDb(r.preamp);
    const bind = parseBind(r.bind);
    if (bind) preset.bind = bind;
    out.push(preset);
  }
  return out;
}

/** 種子值是這個播放器自己調的曲線，不是 參考播放器 內建預設。以 10 段寫，載入時換算成 20 段。 */
const SEED_10: Array<[string, number[]]> = [
  ['平直', [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]],
  ['人聲', [-2, -1, 0, 2, 3, 3, 2, 1, 0, -1]],
  ['重低音', [6, 5, 4, 2, 0, 0, 0, 0, 0, 0]],
  ['古典', [0, 0, 0, 0, 0, 0, -2, -3, -3, -4]],
  ['流行', [-1, 1, 3, 4, 3, 0, -1, -1, -1, -1]],
  ['搖滾', [5, 3, -2, -4, -2, 1, 3, 5, 6, 6]],
  ['爵士', [3, 2, 1, 2, -1, -1, 0, 1, 2, 3]],
  ['電子', [5, 4, 1, 0, -2, 1, 0, 1, 4, 5]],
  ['現場', [-3, 0, 2, 3, 3, 3, 2, 1, 1, 1]],
  ['柔和', [2, 1, 0, 0, -1, -1, -2, -3, -4, -4]],
  ['高音增強', [0, 0, 0, 0, 0, 1, 3, 5, 7, 8]],
  ['低音與高音', [6, 4, 0, -2, -2, 0, 1, 4, 6, 7]],
];

export const SEED_VERSION = '2';

export function seedPresets(): EqPreset[] {
  return SEED_10.map(([name, bands]) => ({ name, bands: migrateBands(bands) ?? flatBands() }));
}

/** 升級種子時只補「沒有同名」的種子；使用者覆寫過的同名預設不動，刪掉的舊種子名稱也不會被補回（第一版只有三個）。 */
export function mergeSeeds(current: EqPreset[], seededVersion: string | null): { presets: EqPreset[]; changed: boolean } {
  if (seededVersion === SEED_VERSION) return { presets: current, changed: false };
  const firstRun = current.length === 0 && seededVersion === null;
  const legacy = new Set(['平直', '人聲', '重低音']);
  const add = seedPresets().filter((s) => !current.some((p) => p.name === s.name) && (firstRun || !legacy.has(s.name)));
  return { presets: [...current, ...add], changed: true };
}
