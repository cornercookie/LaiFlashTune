import { useEffect, useState } from 'react';
import { ACTIONS, FIXED_LOCAL, comboFromEvent, findConflicts, globalComboProblem, isMediaKey, prettyCombo, type Hotkeys, type Scope } from './hotkeys';

/**
 * 快捷鍵設定（P2-6）。按「設定」後按下要用的組合鍵；Esc 取消。
 * 改動立即生效並存檔；全域快捷鍵送給系統註冊，被別的程式佔走的會列出來。
 */
export function HotkeySettings({ hotkeys, globalFailed, onChange }: {
  hotkeys: Hotkeys;
  /** 上一次註冊全域快捷鍵失敗的說明（動作：原因）。 */
  globalFailed: string[];
  onChange: (next: Hotkeys) => void;
}) {
  const [capture, setCapture] = useState<{ scope: Scope; action: string } | null>(null);
  const [note, setNote] = useState('');
  const conflicts = findConflicts(hotkeys);

  useEffect(() => {
    if (!capture) return;
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.code === 'Escape' && !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) { setCapture(null); return; }
      const combo = comboFromEvent(e);
      if (!combo) return;
      if (isMediaKey(combo)) { setNote('媒體鍵交給系統媒體控制處理，不能設成快捷鍵'); setCapture(null); return; }
      // Enter、Delete、Ctrl+F 是固定按鍵；設成本機快捷鍵會搶走它們原本的作用
      if (capture.scope === 'local' && FIXED_LOCAL[combo]) { setNote(`${prettyCombo(combo)} 固定用來「${FIXED_LOCAL[combo]}」，不能設成別的動作`); setCapture(null); return; }
      if (capture.scope === 'global') {
        const problem = globalComboProblem(combo);
        if (problem) { setNote(problem); setCapture(null); return; }
      }
      setNote('');
      onChange({ ...hotkeys, [capture.scope]: { ...hotkeys[capture.scope], [capture.action]: combo } });
      setCapture(null);
    };
    // capture 階段先接住，Shell 的快捷鍵處理才不會把這一下當成動作。
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [capture, hotkeys]);

  const cell = (scope: Scope, action: string) => {
    const combo = hotkeys[scope][action];
    const waiting = capture?.scope === scope && capture.action === action;
    const problem = conflicts[`${scope}:${action}`];
    return (
      <div className="flex items-center gap-1 min-w-0">
        <span className={`truncate text-xs ${problem ? 'text-[var(--accent)]' : combo ? '' : 'text-[var(--muted)]'}`} title={problem || ''}>
          {waiting ? '按下組合鍵…（Esc 取消）' : combo ? prettyCombo(combo) : '未設定'}
        </span>
        <button type="button" className="text-[11px] text-[var(--muted)] hover:text-[var(--accent)] shrink-0" onClick={() => { setNote(''); setCapture({ scope, action }); }}>設定</button>
        {combo && (
          <button type="button" className="text-[11px] text-[var(--muted)] hover:text-[var(--accent)] shrink-0" onClick={() => {
            const next = { ...hotkeys[scope] };
            delete next[action];
            onChange({ ...hotkeys, [scope]: next });
          }}>清除</button>
        )}
      </div>
    );
  };

  const problems = Object.entries(conflicts);
  return (
    <div className="px-6 pb-6 max-w-2xl space-y-2">
      <h2 className="text-[20px] font-bold">快捷鍵</h2>
      <p className="text-xs text-[var(--muted)]">本機快捷鍵在視窗位於前景時有效；全域快捷鍵在其他程式前景或縮到系統匣時也有效，要加上 Ctrl、Alt 或 Win（F1–F24 可以單獨用）。媒體鍵交給系統媒體控制，不能設定。Enter、Delete、Ctrl+F 固定不變。</p>
      <label className="flex items-center gap-2 text-sm">
        快轉、倒退
        <input className="field w-20" type="number" min={1} max={600} value={hotkeys.seekSeconds} onChange={(e) => onChange({ ...hotkeys, seekSeconds: Math.min(600, Math.max(1, Math.round(Number(e.target.value) || 5))) })} />
        秒
      </label>
      <div className="grid gap-x-3 gap-y-1 items-center" style={{ gridTemplateColumns: '140px minmax(0,1fr) minmax(0,1fr)' }}>
        <span className="text-[11px] text-[var(--muted)]">動作</span>
        <span className="text-[11px] text-[var(--muted)]">本機</span>
        <span className="text-[11px] text-[var(--muted)]">全域</span>
        {ACTIONS.map((a) => (
          <div key={a.key} className="contents">
            <span className="text-sm">{a.label}</span>
            {cell('local', a.key)}
            {cell('global', a.key)}
          </div>
        ))}
      </div>
      {note && <div className="text-xs text-[var(--accent)]">{note}</div>}
      {problems.length > 0 && (
        <div className="text-xs text-[var(--accent)] space-y-0.5">
          <div>有衝突（衝突的快捷鍵只有第一個會生效）：</div>
          {problems.map(([k, why]) => {
            const [scope, action] = k.split(':');
            return <div key={k}>{scope === 'local' ? '本機' : '全域'}「{ACTIONS.find((x) => x.key === action)?.label ?? action}」：{why}</div>;
          })}
        </div>
      )}
      {globalFailed.length > 0 && (
        <div className="text-xs text-[var(--accent)] space-y-0.5">
          <div>這些全域快捷鍵沒有註冊成功：</div>
          {globalFailed.map((line) => <div key={line}>{line}</div>)}
        </div>
      )}
    </div>
  );
}
