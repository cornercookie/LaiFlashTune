import { useState } from 'react';
import type { SmartRule, SmartSpec } from '../types';
import { browseFolder } from '../lib/api';
import { OPS, SMART_FIELDS, changeField, checkSpec, fieldType } from './smartSpec';

/**
 * 智慧歌單規則編輯器（P2-5）。欄位只能從白名單選，運算子依欄位型別給；
 * 存檔時後端再驗一次，不接受自由 SQL。新增與編輯共用。
 */
export function SmartEditor({
  initialName, initial, onSave, onClose,
}: {
  initialName: string;
  initial: SmartSpec;
  /** 回傳錯誤訊息（顯示在編輯器裡），或 null 表示存好了。 */
  onSave: (name: string, spec: SmartSpec) => Promise<string | null>;
  onClose: () => void;
}) {
  const [name, setName] = useState(initialName);
  const [spec, setSpec] = useState<SmartSpec>(initial);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  const setRule = (i: number, rule: SmartRule) => setSpec((s) => ({ ...s, rules: s.rules.map((r, j) => (j === i ? rule : r)) }));

  const save = async () => {
    if (!name.trim()) { setError('歌單名稱不能是空的'); return; }
    const problem = checkSpec(spec);
    if (problem) { setError(problem); return; }
    setBusy(true);
    const result = await onSave(name.trim(), spec).catch((e) => (e instanceof Error ? e.message : String(e)));
    setBusy(false);
    if (result) setError(result);
  };

  return (
    <div className="fixed inset-0 z-40 bg-black/50 flex items-start justify-center pt-16" onClick={onClose}>
      <div className="w-[640px] max-w-[92vw] max-h-[80vh] overflow-y-auto bg-[var(--row)] border border-[var(--line-strong)] p-4 text-sm space-y-3" onClick={(e) => e.stopPropagation()} role="dialog" aria-label="智慧歌單規則">
        <div className="flex items-center justify-between">
          <span className="text-xs tracking-widest text-[var(--accent)]">智慧歌單規則</span>
          <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)]" onClick={onClose}>取消</button>
        </div>
        <input className="field" aria-label="歌單名稱" placeholder="歌單名稱" value={name} onChange={(e) => setName(e.target.value)} />
        <div className="flex items-center gap-2">
          <span className="text-xs text-[var(--muted)]">符合</span>
          <select className="field w-auto" aria-label="比對方式" value={spec.matchMode} onChange={(e) => setSpec({ ...spec, matchMode: e.target.value as 'all' | 'any' })}>
            <option value="all">全部條件</option>
            <option value="any">任一條件</option>
          </select>
        </div>
        <div className="space-y-2">
          {spec.rules.map((rule, i) => {
            const t = fieldType(rule.field);
            const input = t === 'date' ? 'date' : t === 'number' ? 'number' : 'text';
            return (
              <div key={i} className="flex flex-wrap items-center gap-2">
                <select className="field w-auto" aria-label="欄位" value={rule.field} onChange={(e) => setRule(i, changeField(rule, e.target.value))}>
                  {SMART_FIELDS.map((f) => <option key={f.key} value={f.key}>{f.label}</option>)}
                </select>
                <select className="field w-auto" aria-label="運算子" value={rule.op} onChange={(e) => setRule(i, { ...rule, op: e.target.value, value2: e.target.value === 'between' ? rule.value2 ?? '' : null })}>
                  {OPS[t].map((o) => <option key={o.key} value={o.key}>{o.label}</option>)}
                </select>
                <input className="field flex-1 min-w-[120px]" type={input} aria-label="值" value={rule.value} onChange={(e) => setRule(i, { ...rule, value: e.target.value })} />
                {rule.op === 'between' && (
                  <>
                    <span className="text-xs text-[var(--muted)]">到</span>
                    <input className="field flex-1 min-w-[120px]" type={input} aria-label="第二個值" value={rule.value2 ?? ''} onChange={(e) => setRule(i, { ...rule, value2: e.target.value })} />
                  </>
                )}
                <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)]" onClick={() => setSpec({ ...spec, rules: spec.rules.filter((_, j) => j !== i) })}>刪除</button>
              </div>
            );
          })}
          <button type="button" className="round w-auto px-3 text-xs" onClick={() => setSpec({ ...spec, rules: [...spec.rules, { field: 'genre', op: 'contains', value: '' }] })}>新增條件</button>
        </div>
        <div className="space-y-1">
          <div className="text-xs text-[var(--muted)]">只收這些資料夾底下的歌（沒有選就是整個曲庫）</div>
          {spec.folders.map((f, i) => (
            <div key={f} className="flex items-center gap-2 text-xs">
              <span className="flex-1 break-all">{f}</span>
              <button type="button" className="text-[var(--muted)] hover:text-[var(--accent)]" onClick={() => setSpec({ ...spec, folders: spec.folders.filter((_, j) => j !== i) })}>移除</button>
            </div>
          ))}
          <button type="button" className="round w-auto px-3 text-xs" onClick={async () => {
            const picked = await browseFolder().catch(() => null);
            if (picked && !spec.folders.includes(picked)) setSpec({ ...spec, folders: [...spec.folders, picked] });
          }}>加入資料夾</button>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-xs text-[var(--muted)]">依</span>
          <select className="field w-auto" aria-label="排序欄位" value={spec.sort?.field ?? 'added_at'} onChange={(e) => setSpec({ ...spec, sort: { field: e.target.value, dir: spec.sort?.dir ?? 'desc' } })}>
            {SMART_FIELDS.map((f) => <option key={f.key} value={f.key}>{f.label}</option>)}
            <option value="random">隨機</option>
          </select>
          {spec.sort?.field !== 'random' && (
            <select className="field w-auto" aria-label="排序方向" value={spec.sort?.dir ?? 'desc'} onChange={(e) => setSpec({ ...spec, sort: { field: spec.sort?.field ?? 'added_at', dir: e.target.value as 'asc' | 'desc' } })}>
              <option value="desc">由大到小</option>
              <option value="asc">由小到大</option>
            </select>
          )}
          <span className="text-xs text-[var(--muted)]">取前</span>
          <input className="field w-24" type="number" min={1} max={100000} aria-label="上限筆數" placeholder="不限" value={spec.limit ?? ''} onChange={(e) => setSpec({ ...spec, limit: e.target.value === '' ? null : Math.floor(Number(e.target.value)) })} />
          <span className="text-xs text-[var(--muted)]">首</span>
        </div>
        {error && <div className="text-xs text-[var(--accent)]">{error}</div>}
        <div className="flex gap-2">
          <button type="button" className="round w-auto px-4 text-xs" disabled={busy} onClick={() => { void save(); }}>儲存並重算</button>
        </div>
      </div>
    </div>
  );
}
