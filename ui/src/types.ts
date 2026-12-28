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
  savedId?: string | null;
  isSelf: boolean;
}

export interface HostStatus {
  sshConnections: number;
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
  connecting: boolean;
  connected: boolean;
  hostName: string;
  routeLabel: string;
  lastError?: string | null;
}

export interface RcsConfig {
  allowSsh: boolean;
  relayAddr: string;
  token: string;
  clientName: string;
  forceRelay: boolean;
  clientAudio: boolean;
  swapCmdCtrl: boolean;
  hostPort: number;
  hostName: string;
  hostFps: number;
  hostBitrateKbps: number;
  hostAudio: boolean;
  autoStartHost: boolean;
}

export interface RcsAppState {
  recentKeys?: string[];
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
        forceRelay: boolean;
        name?: string;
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
