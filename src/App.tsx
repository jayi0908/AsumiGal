import { useState, useEffect, useRef, useCallback } from "react";
import { Layout } from "./components/Layout";
import { LaunchControl } from "./components/LaunchControl";
import { InstancesPage, GameInstance, DetailTab } from "./components/InstancesPage";
import { DiscoveryPage } from "./components/DiscoveryPage";
import { SettingsPage } from "./components/SettingsPage";
import { ToastProvider, useToast } from "./components/ToastProvider";
import { useTheme, ThemeProvider } from "./contexts/ThemeContext";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { register, unregisterAll } from "@tauri-apps/plugin-global-shortcut";
import { BackendService } from "./services/backend";

const INITIAL_INSTANCES: GameInstance[] = [];

function AppContent() {
  const [activeTab, setActiveTab] = useState<"home" | "instances" | "discovery" | "settings">("home");
  const [instances, setInstances] = useState<GameInstance[]>([]);
  const [instanceSettingsTargetId, setInstanceSettingsTargetId] = useState<string | null>(null);
  const [instanceSettingsTargetTab, setInstanceSettingsTargetTab] = useState<DetailTab | null>(null);
  const [focusInstanceId, setFocusInstanceId] = useState<string | null>(null);
  const { config, currentTheme } = useTheme();
  const isDark = currentTheme === "dark";
  const { showToast } = useToast();
  const isLoaded = useRef(false);
  const [dryRunActive, setDryRunActive] = useState(false);
  const [dryRunInstanceId, setDryRunInstanceId] = useState<string | null>(null);
  const dryRunIntervalRef = useRef<number | null>(null);
  const autoPopupCrashRef = useRef(config.autoPopupCrashLog);
  autoPopupCrashRef.current = config.autoPopupCrashLog;
  const configRef = useRef(config);
  configRef.current = config;

  // 辅助函数：对实例列表进行排序（最近启动的在最前，然后是新建的）
  const sortInstances = (list: GameInstance[]) => {
    return [...list].sort((a, b) => {
        // 如果有 lastPlayed，按时间倒序
        const timeA = a.lastPlayed || 0;
        const timeB = b.lastPlayed || 0;
        if (timeA !== timeB) return timeB - timeA;
        // 否则按 ID 倒序（通常意味着按创建时间）
        return b.id.localeCompare(a.id);
    });
  };

  // 核心数据加载函数
  const loadInstancesData = async (isManual = false) => {
    try {
      console.log("正在从后端读取实例数据...");
      const loadedData = await BackendService.loadInstances();

      if (Array.isArray(loadedData)) {
        const sorted = sortInstances(loadedData);
        setInstances(sorted);
        if (isManual) {
          showToast("数据已刷新", "success");
        }
      } else {
        setInstances(INITIAL_INSTANCES);
      }
    } catch (e) {
      console.error("加载失败:", e);
      showToast("数据加载失败", "error");
    }
  };

  useEffect(() => {
    if (!isLoaded.current) {
      isLoaded.current = true;
      loadInstancesData(false);
    }
  }, []);

  const handleUpdateInstances = async (newInstances: GameInstance[]) => {
    const sorted = sortInstances(newInstances);
    setInstances(sorted);
    try {
      await BackendService.saveInstances(sorted);
    } catch (e) { console.error(e); }
  };

  const saveInstancesSnapshot = useCallback((list: GameInstance[]) => {
    BackendService.saveInstances(list).catch((e) => console.error(e));
  }, []);

  const handleToggleDryRun = useCallback((instanceId: string) => {
    if (dryRunActive && dryRunInstanceId === instanceId) {
      if (dryRunIntervalRef.current !== null) {
        clearInterval(dryRunIntervalRef.current);
        dryRunIntervalRef.current = null;
      }
      setInstances((prev) => {
        saveInstancesSnapshot(prev);
        return prev;
      });
      setDryRunActive(false);
      setDryRunInstanceId(null);
    } else if (dryRunActive && dryRunInstanceId !== instanceId) {
      if (dryRunIntervalRef.current !== null) {
        clearInterval(dryRunIntervalRef.current);
        dryRunIntervalRef.current = null;
      }
      setInstances((prev) => {
        saveInstancesSnapshot(prev);
        return prev;
      });
      setDryRunInstanceId(instanceId);
      dryRunIntervalRef.current = window.setInterval(() => {
        setInstances((prev) => {
          const todayKey = new Date().toLocaleDateString("en-CA");
          return prev.map((inst) => {
            if (inst.id === instanceId) {
              const currentHistory = inst.playHistory || {};
              return {
                ...inst,
                totalPlayTime: (inst.totalPlayTime || 0) + 1,
                playHistory: { ...currentHistory, [todayKey]: (currentHistory[todayKey] || 0) + 1 },
              };
            }
            return inst;
          });
        });
      }, 1000);
    } else {
      setDryRunActive(true);
      setDryRunInstanceId(instanceId);
      dryRunIntervalRef.current = window.setInterval(() => {
        setInstances((prev) => {
          const todayKey = new Date().toLocaleDateString("en-CA");
          return prev.map((inst) => {
            if (inst.id === instanceId) {
              const currentHistory = inst.playHistory || {};
              return {
                ...inst,
                totalPlayTime: (inst.totalPlayTime || 0) + 1,
                playHistory: { ...currentHistory, [todayKey]: (currentHistory[todayKey] || 0) + 1 },
              };
            }
            return inst;
          });
        });
      }, 1000);
    }
  }, [dryRunActive, dryRunInstanceId, saveInstancesSnapshot]);

  const gameFinishedGenRef = useRef(0);

  useEffect(() => {
    const generation = ++gameFinishedGenRef.current;

    const unlistenPromise = listen<{ instance_id: string; duration_sec: number }>("game-finished", (event) => {
      if (gameFinishedGenRef.current !== generation) return;
      const { instance_id, duration_sec } = event.payload;
      console.log(`收到游戏结束事件: ID=${instance_id}, 时长=${duration_sec}s`);

      // 如果启动器被自动最小化或隐藏，在游戏退出后恢复显示
      getCurrentWindow().unminimize().catch(() => {});
      getCurrentWindow().show().catch(() => {});

      // 若游戏启动后 6 秒内意外退出且开启了闪退诊断自动跳转，打开该实例的日志与诊断页
      if (duration_sec > 0 && duration_sec <= 6 && (autoPopupCrashRef.current ?? true)) {
        showToast("检测到游戏在启动后快速退出，已打开运行日志与排错诊断", "info");
        setInstanceSettingsTargetId(instance_id);
        setInstanceSettingsTargetTab("logs");
        setActiveTab("instances");
      }

      setInstances((prevInstances) => {
        const todayKey = new Date().toLocaleDateString("en-CA");
        
        const newInstances = prevInstances.map((inst) => {
          if (inst.id === instance_id) {
            const currentHistory = inst.playHistory || {};
            const todayTime = (currentHistory[todayKey] || 0) + duration_sec;
            
            return {
              ...inst,
              totalPlayTime: (inst.totalPlayTime || 0) + duration_sec,
              playHistory: { ...currentHistory, [todayKey]: todayTime },
            };
          }
          return inst;
        });
        
        BackendService.saveInstances(newInstances).catch((e) => console.error(e));

        // 游戏退出后自动增量备份存档至 WebDAV（时长 > 5s 且配置了存档路径）
        const finishedInst = newInstances.find((i) => i.id === instance_id);
        if (
          finishedInst &&
          duration_sec > 5 &&
          finishedInst.savePathTemplate?.trim() &&
          finishedInst.saveSyncEnabled !== false
        ) {
          BackendService.getWebDavConfig()
            .then(({ config: dav }) => {
              if (!dav.enabled || !dav.saveSyncEnabled || !dav.saveAutoBackupOnExit) return;
              const bPath =
                finishedInst.runMode === "parallels"
                  ? `${configRef.current.pdPath}/${finishedInst.bottleName}`
                  : finishedInst.runMode === "direct"
                    ? ""
                    : `${configRef.current.bottlesPath}/${finishedInst.bottleName}`;
              return BackendService.backupInstanceSave({
                instanceId: finishedInst.id,
                instanceName: finishedInst.name,
                savePathTemplate: finishedInst.savePathTemplate || "",
                executablePath: finishedInst.executablePath,
                bottlePath: bPath,
                playTimeSec: finishedInst.totalPlayTime || 0,
                note: "退出自动备份",
                skipIfUnchanged: true,
              }).then((res) => {
                if (res && !res.skipped) {
                  showToast(`${finishedInst.name} 存档已自动同步至云端`, "success");
                }
              });
            })
            .catch(() => {});
        }

        return newInstances;
      });
    });

    return () => {
      unlistenPromise.then((fn) => fn());
    };
  }, []);

  const handleLaunch = async (instance: GameInstance) => {
    try {
      const isDryRun = dryRunActive && dryRunInstanceId === instance.id;
      const bottlePath = instance.runMode === 'parallels'
        ? `${config.pdPath}/${instance.bottleName}`
        : instance.runMode === 'direct'
          ? instance.bottleName
          : `${config.bottlesPath}/${instance.bottleName}`;

      // 启动前检查云端较新存档（若已配置存档路径且开启了启动前检查）
      if (!isDryRun && instance.savePathTemplate?.trim() && instance.saveSyncEnabled !== false) {
        try {
          const { config: dav } = await BackendService.getWebDavConfig();
          if (dav.enabled && dav.saveSyncEnabled && dav.savePreLaunchCheck) {
            const check = await BackendService.checkInstanceSaveSync({
              instanceId: instance.id,
              instanceName: instance.name,
              savePathTemplate: instance.savePathTemplate,
              executablePath: instance.executablePath,
              bottlePath: instance.runMode === 'direct' ? '' : bottlePath,
            });
            if (check.status === 'cloud_newer' && check.manifest.backups.length > 0) {
              const latest = check.manifest.backups[0];
              const shouldPull = window.confirm(
                `检测到云端有较新的《${instance.name}》存档（${latest.deviceName} · ${new Date(latest.createdAt * 1000).toLocaleString('zh-CN', { hour12: false })}）。\n是否在启动游戏前先拉取云端存档？（取消则直接使用本地存档启动）`
              );
              if (shouldPull) {
                await BackendService.restoreInstanceSave({
                  instanceId: instance.id,
                  instanceName: instance.name,
                  savePathTemplate: instance.savePathTemplate,
                  executablePath: instance.executablePath,
                  bottlePath: instance.runMode === 'direct' ? '' : bottlePath,
                  backupFileName: latest.fileName,
                });
                showToast(`已拉取云端存档 ${latest.fileName}`, "success");
              }
            }
          }
        } catch (syncErr) {
          console.warn("启动前存档同步检查跳过:", syncErr);
        }
      }
      const response = await BackendService.launchGame(instance.id, {
        bottle_path: bottlePath,
        game_exe: instance.executablePath,
        crossover_app_path: config.crossoverPath,
        run_mode: instance.runMode || 'crossover',
        dry_run_active: isDryRun,
        command_args: instance.commandArgs || '',
        env_vars: instance.envVars || '',
        work_dir: instance.workDir || '',
        screenshot_dir: instance.screenshotCustomDir ? (instance.screenshotRootDir || '').trim() : '',
        screenshot_target: instance.screenshotTarget === 'focused' ? 'focused' : 'game',
        locale: instance.locale || config.defaultLocale || 'zh_CN.UTF-8',
        wine_debug: (instance.wineDebug || config.enableWineDebugLog) ? '+err,+warn' : '-all',
        retina_mode: (instance.runMode || 'crossover') === 'crossover'
          ? (instance.retinaMode === 'on'
              ? 'on'
              : instance.retinaMode === 'off'
                ? 'off'
                : (config.defaultRetinaMode ?? true) ? 'on' : 'off')
          : undefined,
      });
      showToast(`${instance.name} 启动成功 (PID: ${response})`, "success");

      if (config.onGameLaunchAction === "minimize") {
        getCurrentWindow().minimize().catch(() => {});
      } else if (config.onGameLaunchAction === "hide") {
        getCurrentWindow().hide().catch(() => {});
      }

      // 启动后将该实例设为「当前实例」，使全局截图在无法从焦点窗口归属时也能落到刚启动的实例目录
      setActiveInstanceId(instance.id);

      setInstances((prev) => {
        const now = Date.now();
        const sorted = prev.map((i) =>
          i.id === instance.id ? { ...i, lastPlayed: now } : i
        ).sort((a, b) => (b.lastPlayed || 0) - (a.lastPlayed || 0));
        BackendService.saveInstances(sorted).catch((e) => console.error(e));
        return sorted;
      });
    } catch (error) {
      console.error("启动异常:", error);
      showToast(`${error}`, "error");
    }
  };
  const handleLaunchRef = useRef(handleLaunch);
  handleLaunchRef.current = handleLaunch;

  // 当前选中的实例（由 InstancesPage 上抛，跨 tab 与跨重启保持），供全局快捷键截屏读取其截图配置
  const [activeInstanceId, setActiveInstanceId] = useState<string | null>(() => {
    try { return localStorage.getItem("asumigal_active_instance_id"); } catch { return null; }
  });
  useEffect(() => {
    try {
      if (activeInstanceId) localStorage.setItem("asumigal_active_instance_id", activeInstanceId);
      else localStorage.removeItem("asumigal_active_instance_id");
    } catch { /* ignore */ }
  }, [activeInstanceId]);
  const activeInstance = activeInstanceId ? instances.find(i => i.id === activeInstanceId) : undefined;

  const handleGlobalCapture = async () => {
    try {
      const res = await BackendService.captureGameScreenshot({
        activeInstanceId: activeInstance?.id || "",
        activeRunMode: activeInstance?.runMode || "crossover",
        activeExecutablePath: activeInstance?.executablePath || "",
        activeScreenshotDir: activeInstance?.screenshotCustomDir ? (activeInstance.screenshotRootDir || "").trim() : "",
        activeScreenshotTarget: activeInstance?.screenshotTarget === "focused" ? "focused" : "game"
      });
      const name = res.instanceId ? instances.find(i => i.id === res.instanceId)?.name : null;
      showToast(`${name ? name + " " : ""}截图已保存`, "success");
      window.dispatchEvent(new CustomEvent("asumigal-screenshots-changed", { detail: { instanceId: res.instanceId } }));
    } catch (error) {
      console.error("全局截屏异常:", error);
      showToast(`${error}`, "error");
    }
  };

  const handleGlobalVoiceReplay = async () => {
    try {
      const res = await BackendService.captureVoiceReplay(activeInstance?.id || "");
      const name = instances.find(i => i.id === res.instanceId)?.name;
      showToast(
        `${name ? name + " " : ""}台词语音已截取 (${res.clip.durationSec.toFixed(1)}s)${res.clip.isCloud ? " · 已上云" : ""}`,
        "success"
      );
      window.dispatchEvent(new CustomEvent("asumigal-voices-changed", { detail: { instanceId: res.instanceId } }));
    } catch (error) {
      showToast(`${error}`, "error");
    }
  };

  const handleGlobalVoiceRecord = async () => {
    try {
      const res = await BackendService.toggleVoiceRecording(activeInstance?.id || "");
      if (res.recording) {
        showToast("开始录制游戏语音（再按一次结束并分离 BGM）", "info");
      } else if (res.capture) {
        const name = instances.find(i => i.id === res.capture!.instanceId)?.name;
        showToast(
          `${name ? name + " " : ""}台词语音已保存 (${res.capture.clip.durationSec.toFixed(1)}s)${res.capture.clip.isCloud ? " · 已上云" : ""}`,
          "success"
        );
        window.dispatchEvent(new CustomEvent("asumigal-voices-changed", { detail: { instanceId: res.capture.instanceId } }));
      }
    } catch (error) {
      showToast(`${error}`, "error");
    }
  };

  // 监听后台云端截图更新与语音变更事件
  useEffect(() => {
    let u1: (() => void) | undefined;
    let u2: (() => void) | undefined;
    listen<{ instanceId?: string }>("screenshots-cloud-updated", (e) => {
      window.dispatchEvent(new CustomEvent("asumigal-screenshots-changed", { detail: e.payload }));
    }).then(fn => { u1 = fn; }).catch(() => {});
    listen<{ instanceId?: string }>("voices-changed", (e) => {
      window.dispatchEvent(new CustomEvent("asumigal-voices-changed", { detail: e.payload }));
    }).then(fn => { u2 = fn; }).catch(() => {});
    return () => {
      if (u1) u1();
      if (u2) u2();
    };
  }, []);

  // 注册/更新全局快捷键（截图 + 语音回溯 + 语音起止录制）
  const globalCaptureRef = useRef(handleGlobalCapture);
  globalCaptureRef.current = handleGlobalCapture;
  const globalVoiceReplayRef = useRef(handleGlobalVoiceReplay);
  globalVoiceReplayRef.current = handleGlobalVoiceReplay;
  const globalVoiceRecordRef = useRef(handleGlobalVoiceRecord);
  globalVoiceRecordRef.current = handleGlobalVoiceRecord;

  const [isRecordingShortcut, setIsRecordingShortcut] = useState(false);
  const shortcutQueueRef = useRef<Promise<void>>(Promise.resolve());
  const shortcutGenRef = useRef(0);

  useEffect(() => {
    const onRecording = (e: Event) => {
      const active = Boolean((e as CustomEvent<{ active?: boolean }>).detail?.active);
      setIsRecordingShortcut(active);
    };
    window.addEventListener("asumigal-shortcut-recording", onRecording);
    return () => window.removeEventListener("asumigal-shortcut-recording", onRecording);
  }, []);

  useEffect(() => {
    return () => {
      unregisterAll().catch(() => {});
    };
  }, []);

  useEffect(() => {
    const shotAcc = (config.screenshotShortcut || "cmd+alt+s").trim();
    const replayAcc = (config.voiceReplayShortcut || "cmd+alt+r").trim();
    const recordAcc = (config.voiceRecordShortcut || "cmd+alt+v").trim();
    const gen = ++shortcutGenRef.current;

    shortcutQueueRef.current = shortcutQueueRef.current.then(async () => {
      try {
        await unregisterAll();
      } catch {
        // ignore unregister errors when nothing is registered
      }
      if (gen !== shortcutGenRef.current || isRecordingShortcut) return;

      const entries: Array<{ label: string; acc: string; handler: () => void }> = [
        { label: "截屏", acc: shotAcc, handler: () => globalCaptureRef.current() },
        { label: "语音回溯", acc: replayAcc, handler: () => globalVoiceReplayRef.current() },
        { label: "语音录制", acc: recordAcc, handler: () => globalVoiceRecordRef.current() },
      ];
      const registered = new Set<string>();
      const failed: string[] = [];

      for (const item of entries) {
        if (gen !== shortcutGenRef.current) return;
        const norm = item.acc.toLowerCase();
        if (!norm || registered.has(norm)) continue;
        registered.add(norm);
        try {
          await register(item.acc, (event) => {
            if (event.state === "Pressed") item.handler();
          });
        } catch (error) {
          console.error(`快捷键 [${item.label}: ${item.acc}] 注册失败:`, error);
          failed.push(`${item.label}(${item.acc})`);
        }
      }

      if (gen === shortcutGenRef.current && failed.length > 0) {
        showToast(`以下全局快捷键注册失败（可能被系统或其他应用占用）：${failed.join("、")}`, "error");
      }
    });
  }, [config.screenshotShortcut, config.voiceReplayShortcut, config.voiceRecordShortcut, isRecordingShortcut]);

  // ===== 外部命令行调用（CLI）=====
  // 冷启动：从后端取待处理命令；热启动：监听二次调用转发来的事件
  const [cliPending, setCliPending] = useState<{ action: string; target?: string } | null>(null);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    BackendService.takeCliCommand()
      .then(cmd => { if (cmd) setCliPending(cmd); })
      .catch(() => {});
    listen<{ action: string; target?: string }>("cli-command", (e) => {
      setCliPending(e.payload);
    }).then(un => { unlisten = un; });
    return () => { if (unlisten) unlisten(); };
  }, []);

  useEffect(() => {
    if (!cliPending) return;
    if (cliPending.action === "screenshot") {
      setCliPending(null);
      globalCaptureRef.current();
      return;
    }
    if (cliPending.action === "launch" && cliPending.target) {
      const t = cliPending.target;
      const inst = instances.find(i => i.id === t)
        || instances.find(i => i.name === t)
        || instances.find(i => i.name.includes(t));
      if (inst) {
        setCliPending(null);
        handleLaunchRef.current(inst);
      } else if (instances.length > 0) {
        setCliPending(null);
        showToast(`未找到实例：${t}`, "error");
      }
      // 实例列表尚未加载完成时保留 pending，待 instances 就绪后再处理
    }
  }, [cliPending, instances]);

  const handleStop = async (instance: GameInstance) => {
    try {
      const bottlePath = instance.runMode === 'parallels'
        ? `${config.pdPath}/${instance.bottleName}`
        : instance.runMode === 'direct'
          ? instance.bottleName
          : `${config.bottlesPath}/${instance.bottleName}`;
      const killedPids = await BackendService.stopGame(instance.id, {
        bottle_path: bottlePath,
        game_exe: instance.executablePath,
        crossover_app_path: config.crossoverPath,
        run_mode: instance.runMode || 'crossover',
        command_args: instance.commandArgs || '',
        env_vars: instance.envVars || '',
        work_dir: instance.workDir || ''
      });

      const pidsText = Array.isArray(killedPids) && killedPids.length > 0
        ? `: ${killedPids.join(", ")}`
        : "";
      showToast(`${instance.name} 已发送终止指令${pidsText}`, "success");
    } catch (error) {
      console.error("停止异常:", error);
      showToast(`${error}`, "error");
    }
  };

  const currentDisplayInstance = activeInstance || (instances.length > 0 ? instances[0] : undefined);

  return (
    <Layout 
      activeTab={activeTab} 
      setActiveTab={setActiveTab}
      currentInstance={currentDisplayInstance} 
      bgImage="https://images.unsplash.com/photo-1518709268805-4e9042af9f23?q=80&w=2568&auto=format&fit=crop"
      onRefresh={() => loadInstancesData(true)} 
      bottomAction={
        <LaunchControl 
          instances={instances} 
          selectedId={currentDisplayInstance?.id}
          onSelectInstance={setActiveInstanceId}
          onLaunch={handleLaunch} 
          onGoToSettings={(instance) => {
            setInstanceSettingsTargetId(instance.id);
            setInstanceSettingsTargetTab("overview");
            setFocusInstanceId(instance.id);
            setActiveTab("instances");
          }}
          onStop={handleStop}
          dryRunActive={dryRunActive}
          dryRunInstanceId={dryRunInstanceId}
          onToggleDryRun={handleToggleDryRun}
        />
      }
    >
      {/* Home 页内容 */}
      {activeTab === "home" && (config.showHomeGreeting ?? true) && (
        <div className="max-w-xl mt-20 px-10 animate-in slide-in-from-left-8 fade-in duration-500">
          <h3 className={`text-3xl font-bold mb-2.5 tracking-tight ${isDark ? "text-white drop-shadow-md" : "text-slate-900 drop-shadow-[0_1px_8px_rgba(255,255,255,0.85)]"}`}>
            {config.greetingTitle ?? "Ciallo~ (∠・ω< )⌒★"}
          </h3>
          <p className={`text-base leading-relaxed max-w-md ${isDark ? "text-white/80 drop-shadow" : "text-slate-800 font-medium drop-shadow-[0_1px_6px_rgba(255,255,255,0.8)]"}`}>
            {config.greetingSubtitle ?? "欢迎回来，先輩"}
          </p>
        </div>
      )}

      {/* 实例管理页 */}
      {activeTab === "instances" && (
        <InstancesPage 
          instances={instances} 
          setInstances={handleUpdateInstances} 
          onLaunch={handleLaunch} 
          settingsTargetId={instanceSettingsTargetId}
          settingsTargetTab={instanceSettingsTargetTab}
          onConsumeSettingsTarget={() => {
            setInstanceSettingsTargetId(null);
            setInstanceSettingsTargetTab(null);
          }}
          focusInstanceId={focusInstanceId}
          onConsumeFocusInstance={() => setFocusInstanceId(null)}
          onActiveInstanceIdChange={setActiveInstanceId}
        />
      )}

      {/* 发现页 */}
      {activeTab === 'discovery' && <DiscoveryPage />}
      
      {/* 设置页 */}
      {activeTab === "settings" && (
        <SettingsPage />
      )}

    </Layout>
  );
}

function App() {
  return (
    // --- 2. 关键修复：必须包裹 ThemeProvider，否则 useTheme 会报错导致白屏 ---
    <ThemeProvider>
      <ToastProvider>
        <AppContent />
      </ToastProvider>
    </ThemeProvider>
  );
}

export default App;
