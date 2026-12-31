import type { NativeAction, RcsAppState } from "./types";

declare global {
  interface Window {
    ipc?: {
      postMessage: (message: string) => void;
    };
    webkit?: {
      messageHandlers?: {
        rcs?: {
          postMessage: (message: unknown) => void;
        };
      };
    };
    __rcsOnState?: (state: RcsAppState | string) => void;
    __rcsOnToast?: (message: string) => void;
    __rcsOnWallpaper?: (key: string, jpeg: string | null) => void;
  }
}

// Wry injects its IPC bridge before React mounts. Show the window controls on the first frame.
function initialPlatform(): RcsAppState["platform"] {
  if (typeof window !== "undefined" && window.ipc?.postMessage) return "windows";
  if (typeof navigator !== "undefined" && /iPhone|iPad|iPod/.test(navigator.userAgent)) return "ios";
  return "macos";
}

export const DEFAULT_STATE: RcsAppState = {
  platform: initialPlatform(),
  config: {
    allowTools: true,
    relayAddr: "1.13.141.84:29600",
    token: "dev-secret",
    relayToken: "dev-secret",
    clientName: "RCS Client",
    forceRelay: false,
    clientAudio: true,
    swapCmdCtrl: true,
    hostPort: 29500,
    hostName: "RCS Host",
    hostFps: 60,
    hostBitrateKbps: 12000,
    hostAudio: true,
    autoStartHost: false,
  },
  onlinePeers: [],
  savedDevices: [],
  isRefreshing: false,
  discoveryError: null,
  host: {
    toolConnections: 0,
    supported: true,
    running: false,
    deviceId: "000-000-000",
    boundPort: 29500,
    resolution: "-",
    encodedFps: 0,
    connectedClients: 0,
    statusMessage: "未运行",
    lastError: null,
    localAddresses: [],
  },
  client: {
    connecting: false,
    connected: false,
    hostName: "",
    routeLabel: "",
    lastError: null,
  },
  permissions: {
    required: false,
    screenRecording: true,
    accessibility: true,
  },
  logs: [],
};

export function hasNativeBridge(): boolean {
  return Boolean(
    window.webkit?.messageHandlers?.rcs || window.ipc?.postMessage
  );
}

export function sendNativeAction(action: NativeAction): void {
  const serialized = JSON.stringify(action);
  if (window.webkit?.messageHandlers?.rcs) {
    window.webkit.messageHandlers.rcs.postMessage(serialized);
    return;
  }
  if (window.ipc?.postMessage) {
    window.ipc.postMessage(serialized);
    return;
  }
  // Browser dev preview fallback
  if (action.type === "copyText" && navigator.clipboard) {
    navigator.clipboard.writeText(action.payload.text).catch(() => {});
  }
}
