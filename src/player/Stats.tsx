import { useEffect, useState } from 'react';
import type { LibraryStats, StatCount } from '../types';
import { libraryStats } from '../lib/api';

export function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i += 1; }
  return `${v >= 100 || i === 0 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

export function fmtLong(ms: number): string {
  const totalMin = Math.floor(Math.max(0, ms) / 60000);
  const d = Math.floor(totalMin / 1440);
  const h = Math.floor((totalMin % 1440) / 60);
  const m = totalMin % 60;
  return [d ? `${d} 天` : '', h ? `${h} 小時` : '', `${m} 分`].filter(Boolean).join(' ');
}

function Bars({ rows, value, unit }: { rows: StatCount[]; value: (r: StatCount) => number; unit: string }) {
  const max = Math.max(1, ...rows.map(value));
  if (!rows.length) return <div className="text-sm text-[var(--muted)]">還沒有資料。</div>;
  return (
    <div className="space-y-1">
      {rows.map((r) => (
        <div key={r.key} className="grid items-center gap-2 text-sm" style={{ gridTemplateColumns: 'minmax(0,1fr) 160px 64px' }}>
          <span className="truncate" title={r.key}>{r.key}</span>
          <span className="h-2 bg-[var(--row)]"><span className="block h-2 bg-[var(--accent)]" style={{ width: `${(value(r) / max) * 100}%` }} /></span>
          <span className="num text-right text-[var(--muted)]">{value(r)} {unit}</span>
        </div>
      ))}
    </div>
  );
}

/** 曲庫統計（P2-7）：只讀，每次打開重算。 */
export function StatsView({ onError }: { onError: (text: string) => void }) {
  const [s, setS] = useState<LibraryStats | null>(null);
  useEffect(() => { libraryStats().then(setS).catch((e) => onError(String(e))); }, []);
  if (!s) return <div className="p-6 text-sm text-[var(--muted)]">正在統計…</div>;
  const maxMonth = Math.max(1, ...s.monthly.map((m) => m.plays));
  return (
    <div className="flex-1 overflow-y-auto p-6 space-y-6 max-w-3xl">
      <div className="grid grid-cols-2 md:grid-cols-4 gap-4">
        {[
          ['總曲數', `${s.songs} 首`, s.missing ? `其中 ${s.missing} 首缺檔` : ''],
          ['總長度', fmtLong(s.total_ms), ''],
          ['總容量', fmtBytes(s.total_bytes), ''],
          ['總播放次數', `${s.total_plays} 次`, ''],
        ].map(([label, value, sub]) => (
          <div key={label} className="border border-[var(--line)] p-3">
            <div className="text-[11px] tracking-widest text-[var(--muted)]">{label}</div>
            <div className="text-[20px] font-bold num">{value}</div>
            {sub && <div className="text-[11px] text-[var(--accent)]">{sub}</div>}
          </div>
        ))}
      </div>
      <section>
        <h3 className="text-sm font-bold mb-2">格式分布</h3>
        <Bars rows={s.formats} value={(r) => r.songs} unit="首" />
      </section>
      <section>
        <h3 className="text-sm font-bold mb-2">最常播的歌手</h3>
        <Bars rows={s.top_artists} value={(r) => r.plays} unit="次" />
      </section>
      <section>
        <h3 className="text-sm font-bold mb-2">最常播的專輯</h3>
        <Bars rows={s.top_albums} value={(r) => r.plays} unit="次" />
      </section>
      <section>
        <h3 className="text-sm font-bold mb-2">每月播放量（最近 24 個月，有播放的月份）</h3>
        {s.monthly.length === 0 && <div className="text-sm text-[var(--muted)]">還沒有播放紀錄。</div>}
        <div className="flex items-end gap-1 h-32">
          {s.monthly.map((m) => (
            <div key={m.month} className="flex-1 min-w-[14px] flex flex-col items-center justify-end h-full" title={`${m.month}：${m.plays} 次`}>
              <span className="block w-full bg-[var(--accent)]" style={{ height: `${(m.plays / maxMonth) * 100}%` }} />
            </div>
          ))}
        </div>
        {s.monthly.length > 0 && (
          <div className="flex justify-between text-[11px] text-[var(--muted)] num mt-1"><span>{s.monthly[0].month}</span><span>{s.monthly[s.monthly.length - 1].month}</span></div>
        )}
      </section>
    </div>
  );
}
