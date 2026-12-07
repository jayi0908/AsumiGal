import { useState, useEffect, useCallback } from "react";
import {
  Cloud,
  CloudUpload,
  CloudDownload,
  RefreshCw,
  FolderOpen,
  Search,
  Trash2,
  Loader2,
  CheckCircle2,
  AlertTriangle,
  HardDrive,
} from "lucide-react";
import { open } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import { BackendService } from "../services/backend";
import { useTheme } from "../contexts/ThemeContext";
import { useToast } from "./ToastProvider";
import {
  GameInstance,
  DetectedSaveCandidate,
  SaveSyncStatus,
  SaveBackupRecord,
} from "../types/instance";

interface SaveSyncPanelProps {
  instanceId: string;
  formData: Partial<GameInstance>;
  onUpdateFormData: (updates: Partial<GameInstance>) => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function formatTime(unixSec: number): string {
  if (!unixSec) return "—";
  return new Date(unixSec * 1000).toLocaleString("zh-CN", { hour12: false });
}

function formatPlayTime(sec: number): string {
  if (!sec) return "0分钟";
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  return h > 0 ? `${h}小时${m}分` : `${m}分钟`;
}

export function SaveSyncPanel({
  instanceId,
  formData,
  onUpdateFormData,
}: SaveSyncPanelProps) {
  const { config, currentTheme } = useTheme();
  const isDark = currentTheme === "dark";
  const { showToast } = useToast();

  const [status, setStatus] = useState<SaveSyncStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [detecting, setDetecting] = useState(false);
  const [candidates, setCandidates] = useState<DetectedSaveCandidate[]>([]);
  const [backingUp, setBackingUp] = useState(false);
  const [restoringFile, setRestoringFile] = useState<string | null>(null);
  const [deletingFile, setDeletingFile] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const [confirmRestore, setConfirmRestore] = useState<SaveBackupRecord | null>(null);

  const bottlePath =
    formData.runMode === "parallels"
      ? `${config.pdPath}/${formData.bottleName || ""}`
      : formData.runMode === "direct"
        ? ""
        : `${config.bottlesPath}/${formData.bottleName || config.defaultBottle || "Default"}`;

  const saveTemplate = (formData.savePathTemplate || "").trim();
  const exePath = (formData.executablePath || "").trim();
  const instName = formData.name || "未命名实例";

  const refreshStatus = useCallback(async () => {
    setLoading(true);
    try {
      const res = await BackendService.checkInstanceSaveSync({
        instanceId,
        instanceName: instName,
        savePathTemplate: saveTemplate,
        executablePath: exePath,
        bottlePath,
      });
      setStatus(res);
    } catch (e) {
      showToast(`检查存档状态失败: ${e}`, "error");
    } finally {
      setLoading(false);
    }
  }, [instanceId, instName, saveTemplate, exePath, bottlePath, showToast]);

  useEffect(() => {
    refreshStatus();
  }, [refreshStatus]);

  const handleDetect = async () => {
    setDetecting(true);
    try {
      const found = await BackendService.detectSaveDirectories(exePath, bottlePath);
      setCandidates(found);
      if (found.length === 0) {
        showToast("未自动探测到常见存档目录，请手动选择文件夹", "info");
      } else {
        showToast(`探测到 ${found.length} 个候选存档目录`, "success");
      }
    } catch (e) {
      showToast(`探测失败: ${e}`, "error");
    } finally {
      setDetecting(false);
    }
  };

  const handlePickManualDir = async () => {
    const selected = await open({ directory: true });
    if (selected && typeof selected === "string") {
      // 如果选中的路径位于游戏目录下，自动转换为可移植 {GAME_DIR}/... 模板
      const gameDir = exePath.replace(/\/[^/]+$/, "");
      if (gameDir && selected.startsWith(`${gameDir}/`)) {
        const rel = selected.slice(gameDir.length + 1);
        onUpdateFormData({
          savePathTemplate: `{GAME_DIR}/${rel}`,
          saveSyncEnabled: true,
        });
      } else {
        onUpdateFormData({
          savePathTemplate: selected,
          saveSyncEnabled: true,
        });
      }
    }
  };

  const handleBackupNow = async () => {
    if (!saveTemplate) {
      showToast("请先设置或探测存档目录", "error");
      return;
    }
    setBackingUp(true);
    try {
      const res = await BackendService.backupInstanceSave({
        instanceId,
        instanceName: instName,
        savePathTemplate: saveTemplate,
        executablePath: exePath,
        bottlePath,
        playTimeSec: formData.totalPlayTime || 0,
        note,
        skipIfUnchanged: false,
      });
      showToast(res.message, res.skipped ? "info" : "success");
      setNote("");
      await refreshStatus();
    } catch (e) {
      showToast(`${e}`, "error");
    } finally {
      setBackingUp(false);
    }
  };

  const handleConfirmRestore = async () => {
    if (!confirmRestore) return;
    const file = confirmRestore.fileName;
    setRestoringFile(file);
    try {
      await BackendService.restoreInstanceSave({
        instanceId,
        instanceName: instName,
        savePathTemplate: saveTemplate,
        executablePath: exePath,
        bottlePath,
        backupFileName: file,
      });
      showToast(`已恢复存档 ${file}（原本地存档已自动留存回滚快照）`, "success");
      setConfirmRestore(null);
      await refreshStatus();
    } catch (e) {
      showToast(`${e}`, "error");
    } finally {
      setRestoringFile(null);
    }
  };

  const handleDeleteBackup = async (rec: SaveBackupRecord) => {
    setDeletingFile(rec.fileName);
    try {
      await BackendService.deleteInstanceSaveBackup({
        instanceId,
        instanceName: instName,
        backupFileName: rec.fileName,
      });
      showToast("已删除云端备份", "success");
      await refreshStatus();
    } catch (e) {
      showToast(`${e}`, "error");
    } finally {
      setDeletingFile(null);
    }
  };

  const cardClass = clsx(
    "rounded-xl border p-4 space-y-3",
    isDark
      ? "bg-white/[0.03] border-white/10"
      : "bg-white/75 border-slate-200/90"
  );

  const badgeInfo = (() => {
    switch (status?.status) {
      case "in_sync":
        return {
          text: "与云端一致",
          cls: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-300",
          icon: <CheckCircle2 size={14} />,
        };
      case "cloud_newer":
        return {
          text: "云端有较新存档",
          cls: "bg-amber-500/15 text-amber-600 dark:text-amber-300",
          icon: <AlertTriangle size={14} />,
        };
      case "local_newer":
        return {
          text: "本地有未同步进度",
          cls: "bg-indigo-500/15 text-indigo-600 dark:text-indigo-300",
          icon: <CloudUpload size={14} />,
        };
      case "no_cloud":
        return {
          text: "尚未备份至云端",
          cls: "bg-slate-500/15 text-slate-600 dark:text-slate-300",
          icon: <Cloud size={14} />,
        };
      case "webdav_disabled":
        return {
          text: "未启用 WebDAV",
          cls: "bg-slate-500/15 text-slate-500 dark:text-slate-400",
          icon: <Cloud size={14} />,
        };
      default:
        return {
          text: "待配置存档路径",
          cls: "bg-slate-500/15 text-slate-500 dark:text-slate-400",
          icon: <HardDrive size={14} />,
        };
    }
  })();

  return (
    <div className="space-y-4">
      {/* 存档路径配置 */}
      <div className={cardClass}>
        <div className="flex items-center justify-between gap-3">
          <div>
            <div className="text-sm font-semibold">存档目录路径（支持双盘迁移模板）</div>
            <div className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
              支持变量 <span className="font-mono">{"{GAME_DIR}"}</span>、
              <span className="font-mono">{"{BOTTLE_DOCS}"}</span>、
              <span className="font-mono">{"{BOTTLE_APPDATA}"}</span>，硬盘与本机迁移时自动跟随
            </div>
          </div>
          <button
            type="button"
            onClick={handleDetect}
            disabled={detecting}
            className="px-3 py-1.5 rounded-lg bg-indigo-500/10 hover:bg-indigo-500/20 text-indigo-600 dark:text-indigo-300 text-xs font-medium flex items-center gap-1.5 shrink-0 transition-colors"
          >
            {detecting ? <Loader2 size={14} className="animate-spin" /> : <Search size={14} />}
            自动探测
          </button>
        </div>

        <div className="flex gap-2">
          <input
            value={formData.savePathTemplate || ""}
            onChange={(e) =>
              onUpdateFormData({
                savePathTemplate: e.target.value,
                saveSyncEnabled: true,
              })
            }
            placeholder="例如 {GAME_DIR}/savedata 或 {BOTTLE_DOCS}/厂商/游戏名"
            className="flex-1 bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 rounded-lg px-3.5 py-2 text-sm outline-none font-mono"
          />
          <button
            type="button"
            onClick={handlePickManualDir}
            title="手动选择目录"
            className="px-3 py-2 bg-black/5 dark:bg-white/10 rounded-lg hover:bg-black/10 dark:hover:bg-white/20 transition-colors"
          >
            <FolderOpen size={17} />
          </button>
          {saveTemplate && (
            <button
              type="button"
              onClick={() =>
                BackendService.openSaveDirectory({
                  savePathTemplate: saveTemplate,
                  executablePath: exePath,
                  bottlePath,
                }).catch((e) => showToast(`${e}`, "error"))
              }
              className="px-3 py-2 bg-black/5 dark:bg-white/10 rounded-lg hover:bg-black/10 dark:hover:bg-white/20 transition-colors text-xs font-medium shrink-0"
            >
              打开目录
            </button>
          )}
        </div>

        {status?.resolvedPath && (
          <div className="text-xs text-slate-500 dark:text-slate-400 truncate">
            实际解析路径：<span className="font-mono">{status.resolvedPath}</span>（{status.localFiles} 个文件）
          </div>
        )}

        {candidates.length > 0 && (
          <div className="pt-2 border-t border-black/10 dark:border-white/10 space-y-1.5">
            <div className="text-xs font-medium text-slate-500 dark:text-slate-400">
              点击下方探测结果快速填入：
            </div>
            <div className="max-h-36 overflow-y-auto custom-scrollbar space-y-1">
              {candidates.map((c) => (
                <button
                  key={c.template}
                  type="button"
                  onClick={() => {
                    onUpdateFormData({
                      savePathTemplate: c.template,
                      saveSyncEnabled: true,
                    });
                    setCandidates([]);
                  }}
                  className="w-full text-left px-3 py-1.5 rounded-lg bg-black/[0.03] dark:bg-white/[0.04] hover:bg-indigo-500/10 transition-colors flex items-center justify-between gap-2 text-xs"
                >
                  <span className="font-mono truncate">{c.template}</span>
                  <span className="text-slate-400 shrink-0">
                    {c.source} · {c.fileCount} 文件
                  </span>
                </button>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* 同步操作栏 */}
      <div className={cardClass}>
        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div className="flex items-center gap-2">
            <span
              className={clsx(
                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs font-medium",
                badgeInfo.cls
              )}
            >
              {badgeInfo.icon} {badgeInfo.text}
            </span>
            {status?.localModified ? (
              <span className="text-xs text-slate-500 dark:text-slate-400">
                本地更新：{formatTime(status.localModified)}
              </span>
            ) : null}
          </div>
          <button
            type="button"
            onClick={refreshStatus}
            disabled={loading}
            className="px-2.5 py-1.5 rounded-lg bg-black/5 dark:bg-white/10 hover:bg-black/10 dark:hover:bg-white/15 text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} /> 刷新状态
          </button>
        </div>

        <div className="flex gap-2">
          <input
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="可选备注，例如：进入共通线 / 玲奈线 ED 前"
            className="flex-1 bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 rounded-lg px-3.5 py-2 text-sm outline-none"
          />
          <button
            type="button"
            onClick={handleBackupNow}
            disabled={backingUp || !saveTemplate}
            className="px-4 py-2 bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white rounded-lg text-sm font-medium flex items-center gap-1.5 shrink-0 transition-colors"
          >
            {backingUp ? <Loader2 size={15} className="animate-spin" /> : <CloudUpload size={15} />}
            立即备份到云端
          </button>
        </div>
      </div>

      {/* 云端历史快照列表 */}
      <div className={cardClass}>
        <div className="text-sm font-semibold flex items-center justify-between">
          <span>云端存档快照 ({status?.manifest.backups.length || 0})</span>
          <span className="text-xs font-normal text-slate-500 dark:text-slate-400">
            恢复前会自动在本地留存回滚快照
          </span>
        </div>

        {!status || status.manifest.backups.length === 0 ? (
          <div className="py-8 text-center text-xs text-slate-400 border border-dashed border-black/10 dark:border-white/10 rounded-lg">
            {status?.status === "webdav_disabled"
              ? "请先在「设置 → 云端与媒体」中启用 WebDAV"
              : "云端暂无该实例的历史存档快照"}
          </div>
        ) : (
          <div className="space-y-2 max-h-72 overflow-y-auto custom-scrollbar pr-1">
            {status.manifest.backups.map((rec, idx) => (
              <div
                key={rec.id || rec.fileName}
                className="flex items-center justify-between gap-3 p-3 rounded-lg bg-black/[0.03] dark:bg-white/[0.04] border border-black/5 dark:border-white/5"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-medium truncate">
                      {rec.note || rec.fileName}
                    </span>
                    {idx === 0 && (
                      <span className="px-1.5 py-0.5 text-[10px] rounded bg-indigo-500/15 text-indigo-600 dark:text-indigo-300 font-medium shrink-0">
                        最新
                      </span>
                    )}
                  </div>
                  <div className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                    {formatTime(rec.createdAt)} · {formatBytes(rec.sizeBytes)} · {rec.fileCount} 文件 · {rec.deviceName} · 游玩 {formatPlayTime(rec.playTimeSec)}
                  </div>
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    onClick={() => setConfirmRestore(rec)}
                    disabled={restoringFile === rec.fileName}
                    className="px-2.5 py-1.5 rounded-lg bg-emerald-500/15 hover:bg-emerald-500/25 text-emerald-700 dark:text-emerald-300 text-xs font-medium flex items-center gap-1 transition-colors"
                  >
                    {restoringFile === rec.fileName ? (
                      <Loader2 size={13} className="animate-spin" />
                    ) : (
                      <CloudDownload size={13} />
                    )}
                    恢复
                  </button>
                  <button
                    type="button"
                    onClick={() => handleDeleteBackup(rec)}
                    disabled={deletingFile === rec.fileName}
                    className="p-1.5 rounded-lg text-rose-500 hover:bg-rose-500/15 transition-colors"
                    title="删除此备份"
                  >
                    {deletingFile === rec.fileName ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <Trash2 size={14} />
                    )}
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 恢复确认弹窗 */}
      {confirmRestore && (
        <div
          className="fixed inset-0 z-[80] flex items-center justify-center bg-black/60 backdrop-blur-sm p-4"
          onClick={() => setConfirmRestore(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl bg-white dark:bg-[#1e1e24] border border-slate-200 dark:border-white/10 p-5 shadow-2xl space-y-4"
          >
            <div className="text-base font-semibold">确认恢复云端存档？</div>
            <div className="text-sm text-slate-600 dark:text-slate-300 leading-relaxed">
              将使用 <span className="font-mono">{confirmRestore.fileName}</span>（{formatTime(confirmRestore.createdAt)}）覆盖当前本地存档目录。覆盖前系统会自动在缓存目录留存一份本地回滚快照。
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmRestore(null)}
                className="px-4 py-2 rounded-lg text-sm bg-black/5 dark:bg-white/10 hover:bg-black/10 dark:hover:bg-white/15"
              >
                取消
              </button>
              <button
                type="button"
                onClick={handleConfirmRestore}
                disabled={!!restoringFile}
                className="px-4 py-2 rounded-lg text-sm bg-indigo-600 hover:bg-indigo-500 text-white font-medium flex items-center gap-1.5"
              >
                {restoringFile && <Loader2 size={14} className="animate-spin" />}
                确认恢复
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
