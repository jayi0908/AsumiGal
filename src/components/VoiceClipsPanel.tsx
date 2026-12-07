import { useState, useEffect, useCallback, useRef } from "react";
import {
  Mic,
  Square,
  RotateCcw,
  Play,
  Pause,
  Cloud,
  Trash2,
  FolderOpen,
  Loader2,
  Volume2,
  RefreshCw,
} from "lucide-react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import clsx from "clsx";
import { BackendService } from "../services/backend";
import { useTheme } from "../contexts/ThemeContext";
import { useToast } from "./ToastProvider";
import { VoiceClipItem } from "../types/instance";

interface VoiceClipsPanelProps {
  instanceId: string;
}

function formatDuration(sec: number): string {
  if (!sec || sec < 0) return "0.0s";
  return `${sec.toFixed(1)}s`;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function formatTime(unixSec: number): string {
  if (!unixSec) return "";
  return new Date(unixSec * 1000).toLocaleString("zh-CN", { hour12: false });
}

function modeLabel(mode: string): string {
  if (mode === "direct_lossless") return "无损直录";
  if (mode === "ai_uvr") return "UVR AI 去BGM";
  if (mode.startsWith("spectral_fast")) return "频谱去BGM";
  return mode || "人声提取";
}

export function VoiceClipsPanel({ instanceId }: VoiceClipsPanelProps) {
  const { config, currentTheme } = useTheme();
  const isDark = currentTheme === "dark";
  const { showToast } = useToast();

  const [clips, setClips] = useState<VoiceClipItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [isRecording, setIsRecording] = useState(false);
  const [busyAction, setBusyAction] = useState<"replay" | "record" | null>(null);
  const [playingFile, setPlayingFile] = useState<string | null>(null);
  const [resolvingFile, setResolvingFile] = useState<string | null>(null);
  const [deletingFile, setDeletingFile] = useState<string | null>(null);
  const [draftMeta, setDraftMeta] = useState<
    Record<string, { characterName: string; textNote: string }>
  >({});

  const audioRef = useRef<HTMLAudioElement | null>(null);

  const loadVoices = useCallback(async () => {
    if (!instanceId) return;
    setLoading(true);
    try {
      const list = await BackendService.listInstanceVoices(instanceId);
      setClips(list || []);
      const rec = await BackendService.getVoiceRecordingState();
      setIsRecording(rec);
    } catch (e) {
      showToast(`读取语音收藏失败: ${e}`, "error");
    } finally {
      setLoading(false);
    }
  }, [instanceId, showToast]);

  useEffect(() => {
    loadVoices();
    const onChanged = (e: Event) => {
      const detail = (e as CustomEvent).detail as { instanceId?: string } | undefined;
      if (!detail?.instanceId || detail.instanceId === instanceId) {
        loadVoices();
      }
    };
    window.addEventListener("asumigal-voices-changed", onChanged);
    return () => {
      window.removeEventListener("asumigal-voices-changed", onChanged);
      if (audioRef.current) {
        audioRef.current.pause();
        audioRef.current = null;
      }
    };
  }, [instanceId, loadVoices]);

  const handleCaptureReplay = async () => {
    setBusyAction("replay");
    try {
      const res = await BackendService.captureVoiceReplay(instanceId);
      showToast(
        `已截取台词语音 (${formatDuration(res.clip.durationSec)})${res.clip.isCloud ? " 并已上传云端" : ""}`,
        "success"
      );
      await loadVoices();
    } catch (e) {
      showToast(`${e}`, "error");
    } finally {
      setBusyAction(null);
    }
  };

  const handleToggleRecording = async () => {
    setBusyAction("record");
    try {
      const res = await BackendService.toggleVoiceRecording(instanceId);
      setIsRecording(res.recording);
      if (res.recording) {
        showToast("开始录制游戏语音（可在 Backlog 点播放，完成后再按一次停止）", "info");
      } else if (res.capture) {
        showToast(
          `语音已保存 (${formatDuration(res.capture.clip.durationSec)})${res.capture.clip.isCloud ? " 并已上传云端" : ""}`,
          "success"
        );
        await loadVoices();
      }
    } catch (e) {
      showToast(`${e}`, "error");
    } finally {
      setBusyAction(null);
    }
  };

  const handlePlayToggle = async (clip: VoiceClipItem) => {
    if (playingFile === clip.fileName && audioRef.current) {
      audioRef.current.pause();
      setPlayingFile(null);
      return;
    }
    if (audioRef.current) {
      audioRef.current.pause();
      audioRef.current = null;
    }

    setResolvingFile(clip.fileName);
    try {
      const localPath = clip.hasLocal && clip.filePath
        ? clip.filePath
        : await BackendService.resolveVoiceAudio(instanceId, clip.fileName);

      const audio = new Audio(convertFileSrc(localPath));
      audioRef.current = audio;
      setPlayingFile(clip.fileName);
      audio.onended = () => setPlayingFile(null);
      audio.onerror = () => {
        setPlayingFile(null);
        showToast("音频播放失败", "error");
      };
      await audio.play();
    } catch (e) {
      setPlayingFile(null);
      showToast(`加载音频失败: ${e}`, "error");
    } finally {
      setResolvingFile(null);
    }
  };

  const handleRevealInFinder = async (clip: VoiceClipItem) => {
    try {
      const localPath = clip.hasLocal && clip.filePath
        ? clip.filePath
        : await BackendService.resolveVoiceAudio(instanceId, clip.fileName);
      await revealItemInDir(localPath);
    } catch (e) {
      showToast(`无法在访达中打开: ${e}`, "error");
    }
  };

  const handleSaveMeta = async (clip: VoiceClipItem) => {
    const draft = draftMeta[clip.fileName];
    if (!draft) return;
    if (
      draft.characterName === clip.characterName &&
      draft.textNote === clip.textNote
    ) {
      return;
    }
    try {
      await BackendService.updateVoiceMetadata({
        instanceId,
        fileName: clip.fileName,
        characterName: draft.characterName,
        textNote: draft.textNote,
      });
      setClips((prev) =>
        prev.map((c) =>
          c.fileName === clip.fileName
            ? { ...c, characterName: draft.characterName, textNote: draft.textNote }
            : c
        )
      );
    } catch (e) {
      showToast(`更新备注失败: ${e}`, "error");
    }
  };

  const handleDelete = async (clip: VoiceClipItem) => {
    if (playingFile === clip.fileName && audioRef.current) {
      audioRef.current.pause();
      setPlayingFile(null);
    }
    setDeletingFile(clip.fileName);
    try {
      await BackendService.deleteInstanceVoice(instanceId, clip.fileName);
      setClips((prev) => prev.filter((c) => c.fileName !== clip.fileName));
      showToast("语音已删除", "success");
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

  return (
    <div className="space-y-4">
      {/* 语音采集控制栏 */}
      <div className={cardClass}>
        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div>
            <div className="text-sm font-semibold flex items-center gap-1.5">
              <Volume2 size={16} className="text-indigo-500" />
              游戏台词无 BGM 语音采集（ScreenCaptureKit 进程内录）
            </div>
            <div className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
              游戏运行时自动隔离其他应用声音：支持回溯热键{" "}
              <span className="font-mono text-indigo-500">
                {config.voiceReplayShortcut || "cmd+alt+r"}
              </span>{" "}
              或 Backlog 起止热键{" "}
              <span className="font-mono text-indigo-500">
                {config.voiceRecordShortcut || "cmd+alt+v"}
              </span>
            </div>
          </div>
          <button
            type="button"
            onClick={loadVoices}
            disabled={loading}
            className="px-2.5 py-1.5 rounded-lg bg-black/5 dark:bg-white/10 hover:bg-black/10 dark:hover:bg-white/15 text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} /> 刷新
          </button>
        </div>

        <div className="flex items-center gap-2.5 flex-wrap">
          <button
            type="button"
            onClick={handleCaptureReplay}
            disabled={busyAction !== null}
            className="px-3.5 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            {busyAction === "replay" ? (
              <Loader2 size={14} className="animate-spin" />
            ) : (
              <RotateCcw size={14} />
            )}
            回溯截取刚才的台词
          </button>

          <button
            type="button"
            onClick={handleToggleRecording}
            disabled={busyAction !== null}
            className={clsx(
              "px-3.5 py-2 rounded-lg text-xs font-medium flex items-center gap-1.5 transition-colors disabled:opacity-50",
              isRecording
                ? "bg-rose-600 hover:bg-rose-500 text-white animate-pulse"
                : "bg-black/5 dark:bg-white/10 hover:bg-black/10 dark:hover:bg-white/15"
            )}
          >
            {busyAction === "record" ? (
              <Loader2 size={14} className="animate-spin" />
            ) : isRecording ? (
              <Square size={14} />
            ) : (
              <Mic size={14} />
            )}
            {isRecording ? "结束录制并去 BGM 保存" : "开始精准录制（配合 Backlog）"}
          </button>
        </div>
      </div>

      {/* 语音列表 */}
      <div className={cardClass}>
        <div className="text-sm font-semibold">台词语音匣 ({clips.length})</div>

        {clips.length === 0 ? (
          <div className="py-10 text-center text-xs text-slate-400 border border-dashed border-black/10 dark:border-white/10 rounded-lg space-y-1">
            <div>还没有收藏的台词语音</div>
            <div>启动游戏后，听到喜欢的台词直接按快捷键即可剥离 BGM 并同步到 WebDAV</div>
          </div>
        ) : (
          <div className="space-y-2.5 max-h-[380px] overflow-y-auto custom-scrollbar pr-1">
            {clips.map((clip) => {
              const draft = draftMeta[clip.fileName] || {
                characterName: clip.characterName,
                textNote: clip.textNote,
              };
              const isPlaying = playingFile === clip.fileName;
              const isResolving = resolvingFile === clip.fileName;

              return (
                <div
                  key={clip.fileName}
                  className="p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] border border-black/5 dark:border-white/5 space-y-2"
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="flex items-center gap-2.5 min-w-0">
                      <button
                        type="button"
                        onClick={() => handlePlayToggle(clip)}
                        disabled={isResolving}
                        className="w-8 h-8 rounded-full bg-indigo-600 hover:bg-indigo-500 text-white flex items-center justify-center shrink-0 transition-colors"
                      >
                        {isResolving ? (
                          <Loader2 size={14} className="animate-spin" />
                        ) : isPlaying ? (
                          <Pause size={14} />
                        ) : (
                          <Play size={14} className="ml-0.5" />
                        )}
                      </button>
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <span className="text-xs font-mono font-medium truncate">
                            {clip.fileName}
                          </span>
                          <span className="px-1.5 py-0.5 text-[10px] rounded bg-indigo-500/15 text-indigo-600 dark:text-indigo-300">
                            {modeLabel(clip.separationMode)}
                          </span>
                          {clip.isCloud && (
                            <span className="inline-flex items-center gap-0.5 px-1.5 py-0.5 text-[10px] rounded bg-emerald-500/15 text-emerald-600 dark:text-emerald-300">
                              <Cloud size={10} /> 云端
                            </span>
                          )}
                        </div>
                        <div className="text-[11px] text-slate-500 dark:text-slate-400">
                          {formatDuration(clip.durationSec)} · {formatBytes(clip.sizeBytes)} · {formatTime(clip.createdAt)}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={() => handleRevealInFinder(clip)}
                        className="p-1.5 rounded-lg hover:bg-black/10 dark:hover:bg-white/10 transition-colors"
                        title="在访达中显示"
                      >
                        <FolderOpen size={14} />
                      </button>
                      <button
                        type="button"
                        onClick={() => handleDelete(clip)}
                        disabled={deletingFile === clip.fileName}
                        className="p-1.5 rounded-lg text-rose-500 hover:bg-rose-500/15 transition-colors"
                        title="删除语音"
                      >
                        {deletingFile === clip.fileName ? (
                          <Loader2 size={14} className="animate-spin" />
                        ) : (
                          <Trash2 size={14} />
                        )}
                      </button>
                    </div>
                  </div>

                  {/* 角色与台词备注（失焦自动同步本地+云端） */}
                  <div className="grid grid-cols-3 gap-2">
                    <input
                      value={draft.characterName}
                      onChange={(e) =>
                        setDraftMeta((prev) => ({
                          ...prev,
                          [clip.fileName]: { ...draft, characterName: e.target.value },
                        }))
                      }
                      onBlur={() => handleSaveMeta(clip)}
                      placeholder="角色名（如 玲奈）"
                      className="col-span-1 bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 rounded-lg px-2.5 py-1.5 text-xs outline-none"
                    />
                    <input
                      value={draft.textNote}
                      onChange={(e) =>
                        setDraftMeta((prev) => ({
                          ...prev,
                          [clip.fileName]: { ...draft, textNote: e.target.value },
                        }))
                      }
                      onBlur={() => handleSaveMeta(clip)}
                      placeholder="台词原文 / 备注..."
                      className="col-span-2 bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 rounded-lg px-2.5 py-1.5 text-xs outline-none"
                    />
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
