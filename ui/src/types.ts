export type StreamProfile = "office" | "balanced" | "gaming";

export type PlatformKind = "windows" | "macos" | "ios";

export interface PeerInfo {
  deviceId: string;
  name: string;
  platform: string;
  lanAddrs: string[];
}

export interface SavedDevice {
  id: string;
  name: string;
  address: string;
  deviceId?: string | null;
  platform: string;
  token: string;
  profile: StreamProfile;
}

export interface UnifiedDevice {
  key: string;
  name: string;
  platform: string;
  online: boolean;
  deviceId?: string | null;
  directAddr?: string | null;
  token: string;
  profile: StreamProfile;
  /** 画面最高多少行；0 或没有表示原画 */
  maxHeight?: number;
  savedId?: string | null;
}

export interface HostStatus {
  toolConnections: number;
  supported: boolean;
  running: boolean;
  deviceId: string;
  boundPort: number;
  resolution: string;
  encodedFps: number;
  connectedClients: number;
  statusMessage: string;
  lastError?: string | null;
  localAddresses: string[];
}

export interface PermissionsStatus {
  required: boolean;
  screenRecording: boolean;
  accessibility: boolean;
}

export interface ClientStatus {
  /** 原生端的连接次数；Windows 端没有 */
  attempt?: number;
  /** 正在进行的真实连接阶段；只有 Apple 端会上报 */
  stage?: "finding" | "direct" | "relay" | "handshake" | null;
  connecting: boolean;
  connected: boolean;
  hostName: string;
  routeLabel: string;
  lastError?: string | null;
  /** lastError 的分类，见 explain.ts */
  errorKind?: string | null;
}

export interface RcsConfig {
  allowTools: boolean;
  relayAddr: string;
  token: string;
  relayToken: string;
  clientName: string;
  forceRelay: boolean;
  clientAudio: boolean;
  swapCmdCtrl: boolean;
  hostPort: number;
  hostName: string;
  hostFps: number;
  hostBitrateKbps: number;
  hostAudio: boolean;
  /** 手机和平板没有 */
  launchAtLogin?: boolean;
}

export interface RcsAppState {
  recentKeys?: string[];
  /** 上次连接成功的时间（Unix 秒） */
  recentTimes?: Record<string, number>;
  /** 中继已经返回过在线列表 */
  hasPeerList?: boolean;
  wallpaperRevision?: number;
  platform: PlatformKind;
  config: RcsConfig;
  onlinePeers: PeerInfo[];
  savedDevices: SavedDevice[];
  isRefreshing: boolean;
  discoveryError?: string | null;
  host: HostStatus;
  client: ClientStatus;
  permissions: PermissionsStatus;
  logs: string[];
}

export type NativeAction =
  | { type: "dragWindow" | "minimizeWindow" | "closeWindow" }
  | { type: "getWallpaper"; payload: { id: string } }
  | { type: "tools"; payload: { text: string } }
  | { type: "pickUpload"; payload: { kind: "photos" | "files" } }
  | { type: "shareDownloadedFile"; payload: { name: string } }
  | { type: "discardUpload"; payload: { id: string } }
  | { type: "getState" }
  | { type: "refreshPeers"; silent?: boolean }
  | { type: "toggleHost" }
  | {
      type: "connect";
      payload: {
        wallpaperKey?: string | null;
        deviceId?: string | null;
        directAddr?: string | null;
        token: string;
        profile: StreamProfile;
        maxHeight?: number;
        forceRelay: boolean;
        name?: string;
      };
    }
  | { type: "cancelConnect" }
  | {
      type: "updateSavedDevice";
      payload: {
        id: string;
        name: string;
        platform: string;
        deviceId?: string | null;
        address: string;
        token: string;
      };
    }
  | { type: "saveConfig"; payload: Partial<RcsConfig> }
  | {
      type: "addSavedDevice";
      payload: {
        name: string;
        platform: string;
        deviceId?: string | null;
        address: string;
        token: string;
        profile: StreamProfile;
      };
    }
  | { type: "removeSavedDevice"; payload: { id: string } }
  | { type: "copyText"; payload: { text: string; notice?: string } }
  | { type: "clearLogs" }
  | { type: "refreshPermissions" }
  | { type: "requestPermissions" };
