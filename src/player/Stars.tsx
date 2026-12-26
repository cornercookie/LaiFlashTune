/**
 * 五顆星（P2-4）。手動評分是亮紅色；沒有手動評分時用暗色顯示自動評分（showAuto 開著時）。
 * 點第 n 顆設成 n 星；再點目前那顆就清除手動評分。
 */
export function Stars({ manual, auto, showAuto, onRate, size = 13 }: {
  manual: number | null | undefined;
  auto: number | null | undefined;
  showAuto: boolean;
  onRate?: (stars: number | null) => void;
  size?: number;
}) {
  const shown = manual ?? (showAuto ? auto ?? 0 : 0);
  const isAuto = manual == null && showAuto && !!auto;
  const title = manual != null ? `評分 ${manual} 星（再點一次清除）` : isAuto ? `自動評分 ${auto} 星，點一下改成手動評分` : '還沒評分';
  return (
    <span className="inline-flex items-center gap-[1px]" title={title} onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
      {[1, 2, 3, 4, 5].map((n) => (
        <button
          key={n}
          type="button"
          aria-label={`${n} 星`}
          disabled={!onRate}
          className={`leading-none ${n <= shown ? (isAuto ? 'text-[var(--accent-dim)]' : 'text-[var(--accent)]') : 'text-[var(--line-strong)]'}`}
          style={{ fontSize: size }}
          onClick={() => onRate?.(manual === n ? null : n)}
        >★</button>
      ))}
    </span>
  );
}
