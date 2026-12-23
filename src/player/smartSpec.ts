// 智慧歌單規則編輯器（P2-5）的欄位表。要跟 Rust `smart.rs` 的 FIELDS 一致：改一邊就改另一邊。
import type { SmartRule, SmartSpec } from '../types';

export type FieldType = 'text' | 'number' | 'date';

export const SMART_FIELDS: { key: string; label: string; type: FieldType }[] = [
  { key: 'title', label: '曲名', type: 'text' },
  { key: 'artist', label: '歌手', type: 'text' },
  { key: 'album', label: '專輯', type: 'text' },
  { key: 'album_artist', label: '專輯歌手', type: 'text' },
  { key: 'genre', label: '曲風', type: 'text' },
  { key: 'format', label: '格式', type: 'text' },
  { key: 'path', label: '路徑', type: 'text' },
  { key: 'play_count', label: '播放次數', type: 'number' },
  { key: 'year', label: '年份', type: 'number' },
  { key: 'duration_ms', label: '長度（毫秒）', type: 'number' },
  { key: 'bitrate', label: '位元率（kbps）', type: 'number' },
  { key: 'sample_rate', label: '取樣率（Hz）', type: 'number' },
  { key: 'channels', label: '聲道', type: 'number' },
  { key: 'track_number', label: '音軌號', type: 'number' },
  { key: 'rating', label: '評分（手動）', type: 'number' },
  { key: 'auto_rating', label: '自動評分', type: 'number' },
  { key: 'skip_count', label: '略過次數', type: 'number' },
  { key: 'added_at', label: '加入日期', type: 'date' },
  { key: 'last_played_at', label: '最後播放', type: 'date' },
];

export const OPS: Record<FieldType, { key: string; label: string }[]> = {
  text: [{ key: 'contains', label: '包含' }, { key: 'eq', label: '等於' }, { key: 'neq', label: '不等於' }],
  number: [{ key: 'gt', label: '大於' }, { key: 'lt', label: '小於' }, { key: 'between', label: '介於' }],
  date: [{ key: 'gt', label: '晚於' }, { key: 'lt', label: '早於' }, { key: 'between', label: '介於' }],
};

export function fieldType(key: string): FieldType {
  return SMART_FIELDS.find((f) => f.key === key)?.type ?? 'text';
}

/** 換欄位時，運算子不適用就換成那個型別的第一個。 */
export function changeField(rule: SmartRule, field: string): SmartRule {
  const ops = OPS[fieldType(field)];
  const op = ops.some((o) => o.key === rule.op) && fieldType(field) === fieldType(rule.field) ? rule.op : ops[0].key;
  return { field, op, value: fieldType(field) === fieldType(rule.field) ? rule.value : '', value2: null };
}

export function emptySpec(): SmartSpec {
  return { matchMode: 'all', rules: [{ field: 'genre', op: 'contains', value: '' }], folders: [], sort: { field: 'added_at', dir: 'desc' }, limit: null };
}

/** 前端先擋明顯的錯誤（後端還會再檢查一次）。回傳錯誤訊息或 null。 */
export function checkSpec(spec: SmartSpec): string | null {
  for (const r of spec.rules) {
    const t = fieldType(r.field);
    const vals = r.op === 'between' ? [r.value, r.value2 ?? ''] : [r.value];
    for (const v of vals) {
      if (t === 'number' && (v.trim() === '' || !Number.isFinite(Number(v)))) return '數字條件要填數字';
      if (t === 'date' && !/^\d{4}-\d{2}-\d{2}$/.test(v.trim())) return '日期條件要填 YYYY-MM-DD';
      if (t === 'text' && r.op === 'contains' && !v.trim()) return '「包含」要填文字';
    }
  }
  if (spec.limit != null && !(Number.isInteger(spec.limit) && spec.limit >= 1 && spec.limit <= 100000)) return '上限要在 1 到 100000 首之間';
  return null;
}
