import { useEffect, useState } from "react";
import { ChevronRight, Eye, EyeOff, FileText } from "lucide-react";
import { Licenses } from "./Licenses";
import type { RcsAppState, RcsConfig } from "./types";

/** Saves when editing ends, so half-typed values never reach the connection. */
function Field({ label, value, save, secret, placeholder }: {
  label: string; value: string; save: (value: string) => void; secret?: boolean; placeholder?: string;
}) {
  const [draft, setDraft] = useState(value);
  const [shown, setShown] = useState(false);
  useEffect(() => setDraft(value), [value]);
  return <label className="m-field">
    <span>{label}</span>
    <input type={secret && !shown ? "password" : "text"} value={draft} placeholder={placeholder}
      autoCapitalize="off" autoCorrect="off" autoComplete="off" spellCheck={false} enterKeyHint="done"
      onChange={e => setDraft(e.target.value)}
      onKeyDown={e => e.key === "Enter" && e.currentTarget.blur()}
      onBlur={() => {
        const next = draft.trim();
        if (!next && secret) setDraft(value);
        else if (next !== value) save(next);
      }} />
    {secret && <button type="button" className="m-icon" aria-label={shown ? "隐藏密码" : "显示密码"}
      onClick={() => setShown(!shown)}>{shown ? <EyeOff /> : <Eye />}</button>}
  </label>;
}

function Toggle({ label, hint, on, change }: {
  label: string; hint?: string; on: boolean; change: (on: boolean) => void;
}) {
  return <label className="m-toggle">
    <span>{label}{hint && <small>{hint}</small>}</span>
    <input type="checkbox" role="switch" checked={on} onChange={e => change(e.target.checked)} />
  </label>;
}

export function MobileSettings({ state, update, openLogs }: {
  state: RcsAppState; update: (patch: Partial<RcsConfig>) => void; openLogs: () => void;
}) {
  const { config } = state;
  const relay = !config.relayAddr.trim() ? ["warn", "未设置"]
    : state.discoveryError ? ["bad", "连不上"]
      : state.hasPeerList ? ["good", "已连通"] : ["idle", "正在检测"];
  const unsafe = config.token === "dev-secret";
  return <>
    <h1>设置</h1>
    <dl className="m-list m-status">
      <div><dt>本机</dt><dd>{config.clientName || "未命名"}</dd></div>
      <div><dt>中继服务器</dt><dd className={relay[0]}>{relay[1]}</dd></div>
      <div><dt>连接密码</dt><dd className={unsafe ? "warn" : "good"}>{unsafe ? "默认密码，不安全" : "已自定义"}</dd></div>
    </dl>
    {unsafe && <p className="m-note warn">
      默认密码是公开的。请换掉它，并在你的电脑上填同一个。
    </p>}

    <h3>连接</h3>
    <div className="m-list">
      <Field label="本机名称" value={config.clientName} save={clientName => update({ clientName })} />
      <Field label="连接密码" secret value={config.token} save={token => update({ token })} />
      <Field label="中继服务器" value={config.relayAddr} placeholder="地址:端口"
        save={relayAddr => update({ relayAddr })} />
      <Field label="中继密码" secret value={config.relayToken} save={relayToken => update({ relayToken })} />
      <Toggle label="始终走中继" hint="直连不稳定时再打开，延迟会更高"
        on={config.forceRelay} change={forceRelay => update({ forceRelay })} />
    </div>
    <p className="m-note">所有设备填同一个连接密码，它不会发给中继。中继密码只用来连接中继服务器。</p>

    <h3>操控</h3>
    <div className="m-list">
      <Toggle label="播放远程声音" on={config.clientAudio} change={clientAudio => update({ clientAudio })} />
      <Toggle label="交换 Cmd 和 Ctrl" hint="仅在控制 Windows 时生效，适合外接键盘"
        on={config.swapCmdCtrl} change={swapCmdCtrl => update({ swapCmdCtrl })} />
    </div>

    <h3>其他</h3>
    <div className="m-list m-other">
      <button className="m-link" onClick={openLogs}><FileText /><span>运行日志</span><ChevronRight /></button>
      <Licenses />
    </div>
  </>;
}
