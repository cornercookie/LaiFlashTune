import { useEffect, useState } from 'react';
import type { Playlist, ScheduleAction, ScheduleTask, ScheduleTrigger } from '../types';
import { browseFolder, listPlaylists, scheduleDelete, scheduleList, scheduleSave } from '../lib/api';
import { ALARM_VOLUME, describeAction, describeTrigger } from './scheduleText';

const WEEK = ['日', '一', '二', '三', '四', '五', '六'];
const pad = (n: number) => String(n).padStart(2, '0');
const localNow = (plusMin = 2) => { const d = new Date(Date.now() + plusMin * 60000); return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`; };

const blank = (playlistId: number): ScheduleTask => ({
  id: 0, name: '起床', enabled: true,
  trigger: { kind: 'daily', time: '07:00' },
  action: { kind: 'playPlaylist', playlistId, alarm: true, volume: ALARM_VOLUME, rampSeconds: 60 },
});

/** 鬧鐘與排程（P3-4）。程式要開著才會執行；鬧鐘會試著把睡眠中的電腦喚醒。 */
export function ScheduleView() {
  const [tasks, setTasks] = useState<ScheduleTask[]>([]);
  const [lists, setLists] = useState<Playlist[]>([]);
  const [edit, setEdit] = useState<ScheduleTask | null>(null);
  const [err, setErr] = useState('');
  const reload = () => scheduleList().then(setTasks).catch((e) => setErr(String(e)));
  useEffect(() => { void reload(); listPlaylists().then(setLists).catch(() => {}); const t = setInterval(reload, 30000); return () => clearInterval(t); }, []);
  const name = (id: number) => lists.find((p) => p.id === id)?.name ?? `歌單 ${id}`;

  const save = async (t: ScheduleTask) => {
    setErr('');
    try { await scheduleSave(t); setEdit(null); await reload(); }
    catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
  };

  return (
    <div className="p-6 max-w-3xl space-y-3 text-sm">
      <h2 className="text-[26px] font-bold">鬧鐘與排程</h2>
      <p className="text-[var(--muted)]">程式要開著（可以縮到通知區）才會執行；程式關掉就不會響。播放類的任務會設定喚醒計時器，試著把睡眠中的電腦叫醒，但有些電腦或電源設定不允許喚醒，系統也不一定會告訴我們，第一次用請先試一下。錯過不到 2 分鐘的任務照樣執行，錯過更久的就跳過。</p>
      <button type="button" className="round w-auto px-4" onClick={() => setEdit(blank(lists[0]?.id ?? 0))}>新增任務</button>
      {err && <p className="text-[var(--accent)]">{err}</p>}
      {edit && <TaskEditor task={edit} lists={lists} onSave={save} onClose={() => setEdit(null)} />}
      <ul className="space-y-1">
        {tasks.map((t) => (
          <li key={t.id} className="border-b border-[var(--line)] py-2 flex gap-3 items-start">
            <input type="checkbox" aria-label="啟用" checked={t.enabled} onChange={() => void save({ ...t, enabled: !t.enabled })} />
            <div className="flex-1 min-w-0">
              <div className="font-bold">{t.name}</div>
              <div className="text-xs text-[var(--muted)]">{describeTrigger(t.trigger)}：{describeAction(t.action, name)}</div>
              <div className="text-xs text-[var(--muted)]">{t.enabled && t.nextRun ? `下一次 ${t.nextRun.replace('T', ' ').slice(0, 16)}` : '停用'}{t.lastRun ? `，上次 ${t.lastRun.replace('T', ' ').slice(0, 16)}` : ''}</div>
              {t.note && <div className="text-xs text-[var(--accent)]">{t.note}</div>}
            </div>
            <button type="button" className="text-xs" onClick={() => setEdit(t)}>改</button>
            <button type="button" className="text-xs text-[var(--accent)]" onClick={() => { if (window.confirm(`刪除「${t.name}」？`)) void scheduleDelete(t.id).then(reload); }}>刪除</button>
          </li>
        ))}
        {tasks.length === 0 && <li className="text-xs text-[var(--muted)]">還沒有任務。</li>}
      </ul>
    </div>
  );
}

function TaskEditor({ task, lists, onSave, onClose }: { task: ScheduleTask; lists: Playlist[]; onSave: (t: ScheduleTask) => void; onClose: () => void }) {
  const [t, setT] = useState<ScheduleTask>(task);
  const trig = t.trigger;
  const act = t.action;
  const setTrig = (x: ScheduleTrigger) => setT({ ...t, trigger: x });
  const setAct = (x: ScheduleAction) => setT({ ...t, action: x });
  const time = 'time' in trig ? trig.time : '07:00';
  const changeKind = (k: ScheduleTrigger['kind']) => {
    switch (k) {
      case 'once': return setTrig({ kind: 'once', at: localNow() });
      case 'daily': return setTrig({ kind: 'daily', time });
      case 'weekly': return setTrig({ kind: 'weekly', days: [1, 2, 3, 4, 5], time });
      case 'monthly': return setTrig({ kind: 'monthly', day: 1, time });
      case 'yearly': return setTrig({ kind: 'yearly', month: 1, day: 1, time });
      default: return setTrig({ kind: 'interval', minutes: 30, from: null, to: null });
    }
  };
  const changeAction = (k: ScheduleAction['kind']) => {
    switch (k) {
      case 'playPlaylist': return setAct({ kind: 'playPlaylist', playlistId: lists[0]?.id ?? 0, alarm: true, volume: ALARM_VOLUME, rampSeconds: 60 });
      case 'volume': return setAct({ kind: 'volume', volume: 0.3, fadeSeconds: 30 });
      case 'recordStart': return setAct({ kind: 'recordStart', options: { outputDir: '', split: 'none', minutes: 60, format: 'raw' } });
      default: return setAct({ kind: k } as ScheduleAction);
    }
  };
  return (
    <div className="border border-[var(--line-strong)] p-3 space-y-2">
      <input className="field" aria-label="名稱" value={t.name} onChange={(e) => setT({ ...t, name: e.target.value })} />
      <div className="flex flex-wrap gap-2 items-center">
        <select className="field w-auto" aria-label="什麼時候" value={trig.kind} onChange={(e) => changeKind(e.target.value as ScheduleTrigger['kind'])}>
          <option value="once">一次</option><option value="daily">每天</option><option value="weekly">每週</option>
          <option value="monthly">每月</option><option value="yearly">每年</option><option value="interval">每隔幾分鐘</option>
        </select>
        {trig.kind === 'once' && <input className="field w-auto" type="datetime-local" value={trig.at} onChange={(e) => setTrig({ ...trig, at: e.target.value.slice(0, 16) })} />}
        {'time' in trig && <input className="field w-auto" type="time" value={trig.time} onChange={(e) => setTrig({ ...trig, time: e.target.value })} />}
        {trig.kind === 'weekly' && WEEK.map((w, i) => (
          <label key={i} className="flex items-center gap-1 text-xs"><input type="checkbox" checked={trig.days.includes(i)} onChange={(e) => setTrig({ ...trig, days: e.target.checked ? [...trig.days, i] : trig.days.filter((d) => d !== i) })} />{w}</label>
        ))}
        {trig.kind === 'monthly' && <label className="text-xs">日 <input className="field w-16 num" value={trig.day} onChange={(e) => setTrig({ ...trig, day: Number(e.target.value) || 1 })} /></label>}
        {trig.kind === 'yearly' && <>
          <label className="text-xs">月 <input className="field w-14 num" value={trig.month} onChange={(e) => setTrig({ ...trig, month: Number(e.target.value) || 1 })} /></label>
          <label className="text-xs">日 <input className="field w-14 num" value={trig.day} onChange={(e) => setTrig({ ...trig, day: Number(e.target.value) || 1 })} /></label>
        </>}
        {trig.kind === 'interval' && <>
          <input className="field w-16 num" value={trig.minutes} onChange={(e) => setTrig({ ...trig, minutes: Number(e.target.value) || 1 })} /> 分鐘
          <label className="text-xs">從 <input className="field w-auto" type="time" value={trig.from ?? ''} onChange={(e) => setTrig({ ...trig, from: e.target.value || null })} /></label>
          <label className="text-xs">到 <input className="field w-auto" type="time" value={trig.to ?? ''} onChange={(e) => setTrig({ ...trig, to: e.target.value || null })} /></label>
        </>}
      </div>
      <div className="flex flex-wrap gap-2 items-center">
        <select className="field w-auto" aria-label="做什麼" value={act.kind} onChange={(e) => changeAction(e.target.value as ScheduleAction['kind'])}>
          <option value="playPlaylist">播放歌單</option><option value="next">下一首</option><option value="pause">暫停</option><option value="resume">繼續播放</option>
          <option value="volume">調整音量</option><option value="recordStart">開始錄電台</option><option value="recordStop">停止錄音</option>
          <option value="sleep">電腦睡眠</option><option value="hibernate">電腦休眠</option><option value="shutdown">關機</option><option value="quit">關閉程式</option>
        </select>
        {act.kind === 'playPlaylist' && <>
          <select className="field w-auto" aria-label="歌單" value={act.playlistId} onChange={(e) => setAct({ ...act, playlistId: Number(e.target.value) })}>
            {/* 還沒選（或原本的歌單刪掉了）就明白顯示，不讓畫面看起來像選了第一個 */}
            {!lists.some((p) => p.id === act.playlistId) && <option value={act.playlistId}>請選歌單</option>}
            {lists.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
          <label className="flex items-center gap-1 text-xs"><input type="checkbox" checked={!!act.shuffle} onChange={(e) => setAct({ ...act, shuffle: e.target.checked })} />隨機</label>
          <label className="flex items-center gap-1 text-xs"><input type="checkbox" checked={!!act.alarm} onChange={(e) => setAct({ ...act, alarm: e.target.checked })} />鬧鐘（音量由小漸大）</label>
          {act.alarm && <>
            <label className="text-xs">到 <input className="field w-14 num" value={Math.round((act.volume ?? ALARM_VOLUME) * 100)} onChange={(e) => setAct({ ...act, volume: Math.min(100, Number(e.target.value) || 0) / 100 })} />%</label>
            <label className="text-xs">花 <input className="field w-16 num" value={act.rampSeconds ?? 60} onChange={(e) => setAct({ ...act, rampSeconds: Number(e.target.value) || 0 })} /> 秒</label>
          </>}
        </>}
        {act.kind === 'volume' && <>
          <input className="field w-14 num" value={Math.round(act.volume * 100)} onChange={(e) => setAct({ ...act, volume: Math.min(100, Number(e.target.value) || 0) / 100 })} />%
          <label className="text-xs">漸變 <input className="field w-16 num" value={act.fadeSeconds ?? 0} onChange={(e) => setAct({ ...act, fadeSeconds: Number(e.target.value) || 0 })} /> 秒</label>
        </>}
        {act.kind === 'recordStart' && <>
          <input className="field w-64" placeholder="錄音資料夾" value={act.options.outputDir} onChange={(e) => setAct({ ...act, options: { ...act.options, outputDir: e.target.value } })} />
          <button type="button" className="text-xs" onClick={async () => { const d = await browseFolder().catch(() => null); if (d) setAct({ ...act, options: { ...act.options, outputDir: d } }); }}>選擇…</button>
          <span className="text-xs text-[var(--muted)]">要先在播電台</span>
        </>}
      </div>
      {(act.kind === 'shutdown' || act.kind === 'sleep' || act.kind === 'hibernate') && <p className="text-xs text-[var(--muted)]">執行前會先存好目前的播放狀態。關機前會倒數 60 秒，可以取消；不會強制關閉其他程式。</p>}
      <div className="flex gap-2">
        <button type="button" className="round w-auto px-4" onClick={() => onSave(t)}>儲存</button>
        <button type="button" className="text-xs text-[var(--muted)]" onClick={onClose}>取消</button>
      </div>
    </div>
  );
}
