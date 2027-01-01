/** 与 crates/rcs-net/src/failure.rs 的分类一致 */
export type ErrorKind =
  | "wrongPassword" | "wrongRelayPassword" | "hostNotVerified" | "lockedOut" | "incompatible" | "cancelled"
  | "offline" | "hostStopped" | "hostClosed" | "interrupted" | "gaveUp" | "unknown";

export interface Explanation {
  title: string;
  hint: string;
  /** 用户可能需要去设置里改密码 */
  password?: boolean;
}

/** `null`: the text says more than the kind. */
export const KINDS: Record<ErrorKind, Explanation | null> = {
  wrongPassword: { title: "连接密码不正确", hint: "请确认两台设备的连接密码相同，并且 RCS 都已更新。", password: true },
  wrongRelayPassword: { title: "中继密码不正确", hint: "请在设置里检查中继密码。", password: true },
  hostNotVerified: { title: "无法确认对方身份", hint: "对方没能证明它知道你的连接密码，可能不是你的电脑，已停止连接。" },
  lockedOut: null,
  incompatible: { title: "版本不兼容", hint: "请把两台设备上的 RCS 都更新到最新版。" },
  cancelled: { title: "连接已取消", hint: "需要时可以重新连接。" },
  offline: { title: "设备不在线", hint: "请在那台电脑上打开 RCS，并开启「允许控制本机」。" },
  hostStopped: { title: "对方已停止共享", hint: "那台电脑关闭了「允许控制本机」。需要时请在它上面重新开启。" },
  hostClosed: { title: "对方已断开", hint: "对方关闭了 RCS，或者正在重新启动。" },
  interrupted: null,
  gaveUp: { title: "远控已断开", hint: "网络中断后自动重连没有成功。请检查两边的网络，再重新连接。" },
  unknown: null,
};

/** Older native parts report no kind, only one of these texts. */
const OLD_TEXTS: [RegExp, ErrorKind][] = [
  [/relay rejected.*invalid token/i, "wrongRelayPassword"],
  [/host identity not verified/i, "hostNotVerified"],
  [/invalid token|bad token|version or token|unauthorized|密码不正确/i, "wrongPassword"],
  [/is offline/i, "offline"],
  [/^Disconnected|session ended/i, "gaveUp"],
];

const isKind = (kind: string): kind is ErrorKind => Object.prototype.hasOwnProperty.call(KINDS, kind);

/** Turns the transport's errors into something to act on. The raw text stays available. */
export function explain(text: string, reported?: string | null): Explanation {
  const coded = text.match(/^\[([A-Za-z]+)\] ?/);
  const inText = coded && isKind(coded[1]) ? coded[1] : null;
  const raw = inText ? text.slice(coded![0].length) : text;
  const has = (pattern: RegExp) => pattern.test(raw);

  const locked = raw.match(/(中继|连接)密码错误次数过多，(请在 .+?后再试)/);
  if (locked)
    return { title: `${locked[1]}密码错误次数过多`, hint: `对方已暂停验证密码，${locked[2]}。重试前请先核对${locked[1]}密码。`, password: true };

  let kind = reported && isKind(reported) ? reported : inText;
  if (!kind || kind === "unknown") kind = OLD_TEXTS.find(([pattern]) => has(pattern))?.[1] ?? "unknown";
  const known = KINDS[kind];
  if (known) return known;

  if (kind === "lockedOut")
    return { title: "密码错误次数过多", hint: "对方已暂停验证密码，请稍后再试。重试前请先核对密码。", password: true };
  if (has(/invalid socket address|无效的地址格式/i))
    return { title: "地址格式不正确", hint: "请填写 IP 和端口，例如 192.168.1.10:29500。" };
  if (has(/public relay server|relay ConnectOffer|resolve address|no addresses/i))
    return { title: "连不上中继服务器", hint: "请检查网络，以及设置里的中继地址。" };
  if (has(/unreachable|no route|network is down|not permitted/i))
    return { title: "网络不可用", hint: "请检查网络，并允许 RCS 使用本地网络。" };
  if (has(/中继握手超时|timed out|timeout|没有回应|没有及时回应/i))
    return { title: "连接超时", hint: "对方没有响应。请确认那台电脑没有休眠，并且已开启「允许控制本机」。" };
  if (kind === "interrupted")
    return { title: "网络连接中断", hint: "请检查两边的网络，再重新连接。" };
  return { title: "连接失败", hint: "请稍后重试。" };
}
