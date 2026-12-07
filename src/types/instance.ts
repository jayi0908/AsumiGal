export type RunMode = 'crossover' | 'parallels' | 'direct';
export type GameFileStatus = 'disk' | 'local';
export type ScreenshotTarget = 'game' | 'focused';
export type RetinaModeSetting = 'inherit' | 'on' | 'off';

export interface GameInstance {
  id: string;
  name: string;
  info: string;
  bottleName: string;
  executablePath: string;
  backgroundImage?: string;
  lastPlayed?: number;
  totalPlayTime?: number;
  playHistory?: Record<string, number>;
  runMode?: RunMode;
  gameFileStatus?: GameFileStatus;
  diskGameRoot?: string;
  localGameRoot?: string;
  gameRelativeDir?: string;
  commandArgs?: string;
  envVars?: string;
  workDir?: string;
  isStarred?: boolean;
  isPlaying?: boolean;
  isFinished?: boolean;
  screenshotCustomDir?: boolean;
  screenshotRootDir?: string;
  screenshotTarget?: ScreenshotTarget;
  locale?: string;
  wineDebug?: boolean;
  retinaMode?: RetinaModeSetting;
  savePathTemplate?: string;
  saveSyncEnabled?: boolean;
}

export interface GameLogLine {
  instanceId: string;
  timestamp: string;
  level: 'info' | 'warn' | 'error' | 'system';
  line: string;
}

export interface SearchResult {
  id: string;
  title: string;
  cover: string;
  source: string;
  url: string;
  date?: string | null;
  averageRating?: number | null;
  view?: number | null;
}

export interface ScreenshotItem {
  fileName: string;
  filePath: string;
  thumbPath?: string | null;
  time: number;
  isCloud?: boolean;
  hasLocalOriginal?: boolean;
}

export interface WebDavConfig {
  enabled: boolean;
  serverUrl: string;
  baseDir: string;
  username: string;
  bypassProxy: boolean;
  screenshotCloudEnabled: boolean;
  screenshotRetention: 'keep_cache_mb' | 'release_after_upload' | 'keep_all';
  screenshotCacheMb: number;
  saveSyncEnabled: boolean;
  saveAutoBackupOnExit: boolean;
  savePreLaunchCheck: boolean;
  saveMaxBackups: number;
  voiceCloudEnabled: boolean;
  voiceSeparationMode: 'spectral_fast' | 'ai_uvr' | 'direct_lossless';
  voiceFormat: 'flac' | 'm4a';
  voiceReplaySeconds: number;
  voiceReplayBufferEnabled: boolean;
}

export interface WebDavConfigResponse {
  config: WebDavConfig;
  hasPassword: boolean;
}

export interface DetectedSaveCandidate {
  template: string;
  resolvedPath: string;
  fileCount: number;
  modifiedAt: number;
  source: string;
}

export interface SaveBackupRecord {
  id: string;
  fileName: string;
  createdAt: number;
  sizeBytes: number;
  fileCount: number;
  sha256: string;
  deviceName: string;
  playTimeSec: number;
  note: string;
}

export interface SaveManifest {
  updatedAt: number;
  latestSha256: string;
  backups: SaveBackupRecord[];
}

export interface SaveSyncStatus {
  status: 'in_sync' | 'local_newer' | 'cloud_newer' | 'no_cloud' | 'local_empty' | 'webdav_disabled' | 'unset';
  resolvedPath: string;
  localSha256: string;
  localFiles: number;
  localModified: number;
  manifest: SaveManifest;
}

export interface SaveBackupOutcome {
  skipped: boolean;
  message: string;
  record?: SaveBackupRecord | null;
}

export interface VoiceClipItem {
  id: string;
  fileName: string;
  filePath: string;
  createdAt: number;
  durationSec: number;
  sizeBytes: number;
  characterName: string;
  textNote: string;
  separationMode: string;
  isCloud: boolean;
  hasLocal: boolean;
}

export interface VocalModelStatus {
  ready: boolean;
  hasRuntime: boolean;
  hasModel: boolean;
  modelDir: string;
  modelSizeMb: number;
}

export interface BatchItem {
  id: string;
  selected: boolean;
  dirName: string;
  executables: string[];
  selectedExec: string;
  runMode: RunMode;
  bottleName: string;
  status: 'pending' | 'matching' | 'matched' | 'unmatched';
  matchedResult: SearchResult | null;
  searchResults: SearchResult[];
  manualInfo: Partial<GameInstance>;
}
