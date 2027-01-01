import { Gamepad2, SlidersHorizontal, Type } from "lucide-react";
import type { StreamProfile, UnifiedDevice } from "./types";

export const PROFILES = [
  { value: "office", label: "办公清晰", hint: "上限 8 Mbps", Icon: Type },
  { value: "balanced", label: "均衡", hint: "上限 12 Mbps", Icon: SlidersHorizontal },
  { value: "gaming", label: "游戏高刷", hint: "上限 20 Mbps", Icon: Gamepad2 },
] as const;

export const HEIGHTS = [
  { value: 0, label: "原画" },
  { value: 1440, label: "1440p" },
  { value: 1080, label: "1080p" },
  { value: 720, label: "720p" },
];

export const matchesDevice = (d: UnifiedDevice, query: string) => {
  const normalize = (s: string) => s.toLowerCase().replace(/[\s-]/g, "");
  return [d.name, d.deviceId, d.directAddr, d.platform].some(
    v => v && normalize(v).includes(normalize(query))
  );
};

export function ProfilePicker({ device, select, busy }: {
  device: UnifiedDevice;
  select: (device: UnifiedDevice, profile: StreamProfile) => void;
  busy: boolean;
}) {
  return <section className="quality-picker">
    <div className="quality-heading">串流画质<span>实际码率随网络和主机设置调整</span></div>
    <div className="mode-grid">
      {PROFILES.map(({ value, label, hint, Icon }) => (
        <button key={value} className="mode-btn" disabled={busy}
          aria-pressed={device.profile === value} onClick={() => select(device, value)}>
          <Icon size={19} />
          <span className="mode-text">
            <span className="mode-label">{label}</span>
            <span className="mode-hint">{hint}</span>
          </span>
        </button>
      ))}
    </div>
  </section>;
}

export function ResolutionPicker({ device, select, busy }: {
  device: UnifiedDevice;
  select: (device: UnifiedDevice, height: number) => void;
  busy: boolean;
}) {
  return <section className="quality-picker">
    <div className="quality-heading">画面清晰度<span>只缩小传输的画面，不改对方的显示器设置</span></div>
    <div className="mode-grid heights">
      {HEIGHTS.map(({ value, label }) => (
        <button key={value} className="mode-btn" disabled={busy}
          aria-pressed={(device.maxHeight ?? 0) === value} onClick={() => select(device, value)}>
          <span className="mode-label">{label}</span>
        </button>
      ))}
    </div>
  </section>;
}
