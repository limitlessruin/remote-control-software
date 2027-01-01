import { useState } from "react";
import { sendNativeAction } from "./bridge";
import { Sheet, SheetTitle } from "./MobileConnect";
import type { ConnectPayload } from "./ConnectDialog";
import type { SavedDevice } from "./types";

const formatId = (value: string) =>
  value.replace(/\D/g, "").slice(0, 9).replace(/(\d{3})(?=\d)/g, "$1-");

/** Adds the default port to a bare IP address. */
const withPort = (value: string) => {
  let address = value.trim();
  if (/^[0-9a-f:]*:[0-9a-f:]*:[0-9a-f:]*$/i.test(address)) address = `[${address}]`;
  return /^(\d{1,3}(\.\d{1,3}){3}|\[[0-9a-f:]+\])$/i.test(address) ? address + ":29500" : address;
};

export type FormStart = Partial<SavedDevice>;

export function DeviceForm({ start, token, onClose, connect }: {
  start: FormStart;
  token: string;
  onClose: () => void;
  connect: (payload: ConnectPayload) => void;
}) {
  const editing = !!start.id;
  const [byId, setById] = useState(!start.address || !!start.deviceId);
  const [id, setId] = useState(formatId(start.deviceId ?? ""));
  const [address, setAddress] = useState(start.address ?? "");
  const [name, setName] = useState(start.name ?? "");
  const [platform, setPlatform] = useState(start.platform || "windows");
  const [code, setCode] = useState(start.token && start.token !== token ? start.token : "");
  const target = withPort(address);
  const goodAddress = /^(\d{1,3}(\.\d{1,3}){3}|\[[0-9a-f:]+\]):\d{1,5}$/i.test(target);
  const ready = byId ? id.length === 11 : goodAddress;
  // An address the device already has is kept while its ID is edited, and the other way round.
  const chosenId = (byId ? id : start.deviceId) || null;
  const chosenAddress = byId ? start.address ?? "" : target;

  const save = () => {
    const payload = {
      name: name.trim() || (byId ? id : target), platform, deviceId: chosenId,
      address: chosenAddress, token: code, profile: start.profile ?? "balanced" as const,
    };
    sendNativeAction(start.id
      ? { type: "updateSavedDevice", payload: { ...payload, id: start.id } }
      : { type: "addSavedDevice", payload });
    onClose();
  };

  return <Sheet label={editing ? "编辑设备" : "添加设备"} onClose={onClose}>
    <SheetTitle title={editing ? "编辑设备" : "添加设备"} onClose={onClose} />
    <form onSubmit={e => { e.preventDefault(); if (ready) save(); }}>
      <div className="m-segments" role="group" aria-label="添加方式">
        <button type="button" aria-pressed={byId} onClick={() => setById(true)}>设备号</button>
        <button type="button" aria-pressed={!byId} onClick={() => setById(false)}>IP 直连</button>
      </div>
      {byId ? <label className="m-input">设备号
        <input inputMode="numeric" autoComplete="off" placeholder="9 位数字" value={id}
          onChange={e => setId(formatId(e.target.value))} />
        <small>在电脑的 RCS 左下角可以看到</small>
      </label> : <label className="m-input">IP 地址
        <input inputMode="url" autoCapitalize="off" autoCorrect="off" autoComplete="off" spellCheck={false}
          placeholder="192.168.1.10" value={address} onChange={e => setAddress(e.target.value)} />
        <small>{address && !goodAddress ? "请填写 IP 地址，例如 192.168.1.10 或 192.168.1.10:29500" : "不填端口时使用 29500"}</small>
      </label>}
      <label className="m-input">名称
        <input placeholder="可选，例如 书房电脑" value={name} onChange={e => setName(e.target.value)} />
      </label>
      <div className="m-input">系统
        <div className="m-segments" role="group" aria-label="系统">
          {[["windows", "Windows"], ["macos", "Mac"]].map(([value, label]) =>
            <button type="button" key={value} aria-pressed={platform === value}
              onClick={() => setPlatform(value)}>{label}</button>)}
        </div>
      </div>
      <label className="m-input">连接密码
        <input type="password" autoComplete="off" placeholder="留空则使用设置里的密码" value={code}
          onChange={e => setCode(e.target.value)} />
      </label>
      <button className="m-primary" disabled={!ready}>保存</button>
      {!editing && <button type="button" className="m-secondary" disabled={!ready} onClick={() => {
        onClose();
        connect({
          deviceId: byId ? id : null, directAddr: byId ? null : target, token: code || token,
          profile: "balanced", forceRelay: false, name: name.trim() || undefined,
        });
      }}>不保存，直接连接</button>}
    </form>
  </Sheet>;
}
