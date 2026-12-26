import { COLUMNS, GROUP_LABELS, type ColumnKey, type GroupMode, type ViewConfig } from './listView';

/** 清單的「顯示」面板（P2-1）：分組範本、單行／雙行、欄位。每個歌單各自保存；其他清單用預設。 */
export function ViewSettings({
  view, scopeLabel, onChange, onSaveDefault, onReset, onClose,
}: {
  view: ViewConfig;
  /** 「這個歌單」或「所有清單（預設）」，說明改動存到哪裡。 */
  scopeLabel: string;
  onChange: (next: ViewConfig) => void;
  onSaveDefault?: () => void;
  onReset: () => void;
  onClose: () => void;
}) {
  const toggleColumn = (key: ColumnKey, on: boolean) => {
    const columns = on ? [...view.columns, key] : view.columns.filter((c) => c !== key);
    // 依 COLUMNS 的固定順序排，打勾的先後不影響欄位順序。
    const order = COLUMNS.map((c) => c.key);
    columns.sort((a, b) => order.indexOf(a) - order.indexOf(b));
    onChange({ ...view, columns });
  };
  return (
    <div className="fixed z-30 right-[280px] top-[132px] w-[300px] bg-[var(--row)] border border-[var(--line-strong)] p-3 text-sm space-y-3" onClick={(e) => e.stopPropagation()} role="dialog" aria-label="清單顯示設定">
      <div className="flex items-center justify-between">
        <span className="text-xs text-[var(--muted)]">顯示設定：{scopeLabel}</span>
        <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)]" onClick={onClose}>關閉</button>
      </div>
      <label className="block space-y-1">
        <span className="text-xs text-[var(--muted)]">分組</span>
        <select className="field" value={view.group} onChange={(e) => onChange({ ...view, group: e.target.value as GroupMode })}>
          {(Object.keys(GROUP_LABELS) as GroupMode[]).map((g) => <option key={g} value={g}>{GROUP_LABELS[g]}</option>)}
        </select>
      </label>
      {view.group === 'custom' && (
        <label className="block space-y-1">
          <span className="text-xs text-[var(--muted)]">範本（%album% %artist% %albumartist% %genre% %year% %folder% %format%）</span>
          <input className="field" maxLength={200} value={view.template} onChange={(e) => onChange({ ...view, template: e.target.value })} />
        </label>
      )}
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={view.twoLine} onChange={(e) => onChange({ ...view, twoLine: e.target.checked })} />
        <span>雙行（第二行顯示歌手 · 專輯 · 格式）</span>
      </label>
      <div>
        <div className="text-xs text-[var(--muted)] mb-1">欄位（拖曳表頭右緣可調寬度；太窄時先藏數字欄）</div>
        <div className="grid grid-cols-2 gap-x-2 gap-y-1">
          {COLUMNS.map((c) => (
            <label key={c.key} className="flex items-center gap-2">
              <input type="checkbox" disabled={c.key === 'title'} checked={c.key === 'title' || view.columns.includes(c.key)} onChange={(e) => toggleColumn(c.key, e.target.checked)} />
              <span>{c.label}</span>
            </label>
          ))}
        </div>
      </div>
      <div className="flex flex-wrap gap-2">
        {onSaveDefault && <button type="button" className="round w-auto px-3 text-xs" onClick={onSaveDefault}>設為所有清單的預設</button>}
        <button type="button" className="round w-auto px-3 text-xs" onClick={onReset}>恢復預設</button>
      </div>
    </div>
  );
}
