use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::path::BaseDirectory;
use tauri::{command, AppHandle, Emitter, Manager};

use crate::runner::get_running_instances;
use crate::screenshot::find_capture_target_for_audio;
use crate::storage;
use crate::vocal_isolator;
use crate::webdav::{self, WebDavClient};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const MAX_RING_SECONDS: usize = 30;
const MAX_RING_SAMPLES: usize = (SAMPLE_RATE as usize) * CHANNELS * MAX_RING_SECONDS;
const MAX_MANUAL_REC_SAMPLES: usize = (SAMPLE_RATE as usize) * CHANNELS * 120; // 单条手动录制上限 2 分钟

#[cfg(target_os = "macos")]
extern "C" {
    fn sck_start_game_audio_capture(
        window_id: u32,
        pids_ptr: *const i32,
        pids_len: i32,
        owner_utf8: *const std::os::raw::c_char,
    ) -> i32;
    fn sck_stop_game_audio_capture();
    fn sck_is_capturing() -> i32;
}

struct AudioCaptureBuffer {
    ring: VecDeque<f32>,
    manual_recording: Option<Vec<f32>>,
    active_instance_id: Option<String>,
    /// 当用户在 macOS 菜单栏手动点击「停止共享」后进入冷却，避免后台线程 2 秒后立刻重新拉起
    external_stop_until: u64,
}

impl Default for AudioCaptureBuffer {
    fn default() -> Self {
        Self {
            ring: VecDeque::with_capacity(MAX_RING_SAMPLES / 4),
            manual_recording: None,
            active_instance_id: None,
            external_stop_until: 0,
        }
    }
}

static AUDIO_STATE: OnceLock<Mutex<AudioCaptureBuffer>> = OnceLock::new();

fn audio_state() -> &'static Mutex<AudioCaptureBuffer> {
    AUDIO_STATE.get_or_init(|| Mutex::new(AudioCaptureBuffer::default()))
}

/// 由 Swift `sck_audio.swift` 回调：写入 48kHz 立体声交错浮点帧到环形缓冲与手动录制缓冲
#[no_mangle]
pub extern "C" fn asumigal_on_sck_audio_frames(
    frames: *const f32,
    frame_count: i32,
    sample_rate: i32,
) {
    if frames.is_null() || frame_count <= 0 {
        return;
    }
    let count = frame_count as usize;
    let slice = unsafe { std::slice::from_raw_parts(frames, count * CHANNELS) };

    // 若设备采样率不是 48000Hz，做轻量线性重采样
    let resampled: Vec<f32>;
    let target_slice: &[f32] = if sample_rate > 0 && sample_rate as u32 != SAMPLE_RATE {
        let ratio = (sample_rate as f64) / (SAMPLE_RATE as f64);
        let out_frames = ((count as f64) / ratio).round().max(1.0) as usize;
        let mut out = Vec::with_capacity(out_frames * CHANNELS);
        for i in 0..out_frames {
            let src_pos = i as f64 * ratio;
            let idx0 = (src_pos.floor() as usize).min(count.saturating_sub(1));
            let idx1 = (idx0 + 1).min(count.saturating_sub(1));
            let frac = (src_pos - idx0 as f64) as f32;
            let l = slice[idx0 * 2] * (1.0 - frac) + slice[idx1 * 2] * frac;
            let r = slice[idx0 * 2 + 1] * (1.0 - frac) + slice[idx1 * 2 + 1] * frac;
            out.push(l);
            out.push(r);
        }
        resampled = out;
        &resampled
    } else {
        slice
    };

    if let Ok(mut guard) = audio_state().lock() {
        for &s in target_slice {
            if guard.ring.len() >= MAX_RING_SAMPLES {
                guard.ring.pop_front();
            }
            guard.ring.push_back(s);
        }
        if let Some(rec) = guard.manual_recording.as_mut() {
            if rec.len() < MAX_MANUAL_REC_SAMPLES {
                let remain = MAX_MANUAL_REC_SAMPLES - rec.len();
                let take = target_slice.len().min(remain);
                rec.extend_from_slice(&target_slice[..take]);
            }
        }
    }
}

/// 由 Swift `sck_audio.swift` 回调：当系统或用户在菜单栏点击「停止共享」终止捕获时清理状态并进入冷却
#[no_mangle]
pub extern "C" fn asumigal_on_sck_stream_stopped() {
    if let Ok(mut guard) = audio_state().lock() {
        guard.ring.clear();
        guard.manual_recording = None;
        guard.active_instance_id = None;
        guard.external_stop_until = now_unix_secs().saturating_add(120);
    }
}

#[cfg(target_os = "macos")]
fn try_start_sck_for_running() -> Result<String, String> {
    let running = get_running_instances();
    let target_inst = running
        .first()
        .ok_or_else(|| "当前没有正在运行的游戏实例，请先启动游戏后再开始录制".to_string())?;
    let (win_id, pids, owner) = find_capture_target_for_audio(target_inst)
        .ok_or_else(|| "未找到正在运行的游戏窗口或音频进程，请确认游戏已正常启动".to_string())?;
    let c_owner = CString::new(owner).ok();
    let owner_ptr = c_owner
        .as_ref()
        .map(|c| c.as_ptr())
        .unwrap_or(std::ptr::null());
    let pids_ptr = if pids.is_empty() {
        std::ptr::null()
    } else {
        pids.as_ptr()
    };
    let ok = unsafe {
        sck_start_game_audio_capture(win_id, pids_ptr, pids.len() as i32, owner_ptr)
    };
    if ok == 0 {
        return Err("当前系统版本不支持 ScreenCaptureKit 音频捕获（需要 macOS 13.0+）".into());
    }
    if let Ok(mut g) = audio_state().lock() {
        g.active_instance_id = Some(target_inst.instance_id.clone());
        g.external_stop_until = 0;
    }
    Ok(target_inst.instance_id.clone())
}

/// 后台音频监控线程：仅在「显式开启常驻回溯缓冲」或「手动起止录制进行中」且有游戏运行时挂接 ScreenCaptureKit，
/// 平时零打扰、不会在启动游戏时自动触发 macOS 菜单栏屏幕共享提示。
pub fn start_audio_monitor_background(app: AppHandle) {
    #[cfg(target_os = "macos")]
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(2));
        let running = get_running_instances();
        let capturing = unsafe { sck_is_capturing() != 0 };
        let replay_enabled = webdav::load_webdav_config(&app).voice_replay_buffer_enabled;

        let (manual_active, cooled_down) = audio_state()
            .lock()
            .map(|g| (g.manual_recording.is_some(), now_unix_secs() >= g.external_stop_until))
            .unwrap_or((false, true));

        let should_capture = !running.is_empty() && (manual_active || (replay_enabled && cooled_down));

        if !should_capture {
            if capturing {
                unsafe { sck_stop_game_audio_capture() };
                if let Ok(mut g) = audio_state().lock() {
                    g.ring.clear();
                    g.active_instance_id = None;
                    if running.is_empty() {
                        g.manual_recording = None;
                    }
                }
            }
            continue;
        }

        if !capturing {
            let _ = try_start_sck_for_running();
        }
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceClipItem {
    pub id: String,
    pub file_name: String,
    pub file_path: String,
    pub created_at: u64,
    pub duration_sec: f32,
    pub size_bytes: u64,
    pub character_name: String,
    pub text_note: String,
    pub separation_mode: String,
    pub is_cloud: bool,
    pub has_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct VoiceManifest {
    pub updated_at: u64,
    pub clips: Vec<VoiceClipItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCaptureResult {
    pub instance_id: String,
    pub clip: VoiceClipItem,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceToggleResult {
    pub recording: bool,
    pub capture: Option<VoiceCaptureResult>,
}

fn voice_local_dir(app: &AppHandle, instance_id: &str) -> PathBuf {
    app.path()
        .resolve(
            format!("cloud_cache/voices/{}", webdav::short_instance_id(instance_id)),
            BaseDirectory::AppCache,
        )
        .unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("asumigal_voices")
                .join(webdav::short_instance_id(instance_id))
        })
}

fn local_voice_manifest_path(app: &AppHandle, instance_id: &str) -> PathBuf {
    voice_local_dir(app, instance_id).join("index.json")
}

fn load_local_voice_manifest(app: &AppHandle, instance_id: &str) -> VoiceManifest {
    let p = local_voice_manifest_path(app, instance_id);
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_local_voice_manifest(
    app: &AppHandle,
    instance_id: &str,
    manifest: &VoiceManifest,
) -> Result<(), String> {
    let p = local_voice_manifest_path(app, instance_id);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建语音缓存目录失败: {}", e))?;
    }
    let json =
        serde_json::to_string_pretty(manifest).map_err(|e| format!("序列化语音索引失败: {}", e))?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, &json).map_err(|e| format!("写入语音索引失败: {}", e))?;
    fs::rename(&tmp, &p).map_err(|e| format!("保存语音索引失败: {}", e))?;
    Ok(())
}

fn write_wav_16bit_stereo(samples: &[f32], sample_rate: u32, out_path: &Path) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建音频输出目录失败: {}", e))?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut f = File::create(out_path).map_err(|e| format!("创建 WAV 文件失败: {}", e))?;
    let byte_rate = sample_rate * 2 * 2;
    let block_align: u16 = 4;

    f.write_all(b"RIFF").map_err(|e| e.to_string())?;
    f.write_all(&(36 + data_bytes).to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(b"WAVE").map_err(|e| e.to_string())?;
    f.write_all(b"fmt ").map_err(|e| e.to_string())?;
    f.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?; // PCM
    f.write_all(&2u16.to_le_bytes()).map_err(|e| e.to_string())?; // stereo
    f.write_all(&sample_rate.to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(&byte_rate.to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(&block_align.to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(&16u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"data").map_err(|e| e.to_string())?;
    f.write_all(&data_bytes.to_le_bytes())
        .map_err(|e| e.to_string())?;

    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    f.write_all(&pcm).map_err(|e| e.to_string())?;
    Ok(())
}

fn encode_audio_clip(
    samples: &[f32],
    out_dir: &Path,
    base_name: &str,
    format: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("创建语音目录失败: {}", e))?;
    let wav_path = out_dir.join(format!("{}.wav", base_name));
    write_wav_16bit_stereo(samples, SAMPLE_RATE, &wav_path)?;

    let (ext, args): (&str, Vec<&str>) = match format.trim() {
        "m4a" => ("m4a", vec!["-f", "m4af", "-d", "aac", "-b", "192000"]),
        _ => ("flac", vec!["-f", "flac", "-d", "flac"]),
    };
    let final_path = out_dir.join(format!("{}.{}", base_name, ext));

    let status = Command::new("/usr/bin/afconvert")
        .args(&args)
        .arg(&wav_path)
        .arg(&final_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    if let Ok(st) = status {
        if st.success() && final_path.is_file() {
            let _ = fs::remove_file(&wav_path);
            return Ok(final_path);
        }
    }
    // 若 afconvert 失败则直接保留无损 WAV
    Ok(wav_path)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn timestamp_tag() -> String {
    Command::new("date")
        .arg("+%Y%m%d_%H%M%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| now_unix_secs().to_string())
}

fn resolve_target_instance_id(active_instance_id: &str) -> Result<String, String> {
    let running = get_running_instances();
    if let Some(first) = running.first() {
        return Ok(first.instance_id.clone());
    }
    let active = active_instance_id.trim();
    if !active.is_empty() {
        return Ok(active.to_string());
    }
    Err("当前没有正在运行或选中的实例，请先启动游戏".into())
}

async fn finalize_and_store_voice(
    app: &AppHandle,
    instance_id: String,
    raw_samples: Vec<f32>,
) -> Result<VoiceCaptureResult, String> {
    if raw_samples.len() < (SAMPLE_RATE as usize) * CHANNELS / 4 {
        return Err("捕获到的音频过短（不足 0.25 秒），请确认游戏正在运行、已授予屏幕录制权限且有语音播放".into());
    }

    let cfg = webdav::load_webdav_config(app);
    let mode = cfg.voice_separation_mode.clone();
    let format = cfg.voice_format.clone();
    let app_clone = app.clone();

    let (processed, effective_mode) =
        tokio::task::spawn_blocking(move || vocal_isolator::process_voice_audio(&app_clone, &raw_samples, &mode))
            .await
            .map_err(|e| format!("音频人声分离任务异常: {}", e))?;

    let duration_sec = (processed.len() / CHANNELS) as f32 / SAMPLE_RATE as f32;
    let ts = timestamp_tag();
    let base_name = format!("Voice_{}", ts);
    let out_dir = voice_local_dir(app, &instance_id);
    let encoded_path = encode_audio_clip(&processed, &out_dir, &base_name, &format)?;

    let file_name = encoded_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let size_bytes = fs::metadata(&encoded_path).map(|m| m.len()).unwrap_or(0);
    let now = now_unix_secs();

    let mut clip = VoiceClipItem {
        id: format!("v_{}_{}", now, ts),
        file_name: file_name.clone(),
        file_path: encoded_path.to_string_lossy().into_owned(),
        created_at: now,
        duration_sec,
        size_bytes,
        character_name: String::new(),
        text_note: String::new(),
        separation_mode: effective_mode,
        is_cloud: false,
        has_local: true,
    };

    // 若开启 WebDAV 语音云端存储，上传音频并同步 voices/index.json
    if let Ok(Some((client, wcfg))) = WebDavClient::from_app(app) {
        if wcfg.voice_cloud_enabled {
            let inst_name = storage::find_instance_name(app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_audio = format!("{}/voices/{}", remote_inst, file_name);
            let ctype = if file_name.ends_with(".flac") {
                "audio/flac"
            } else if file_name.ends_with(".m4a") {
                "audio/mp4"
            } else {
                "audio/wav"
            };
            if client.put_file(&remote_audio, &encoded_path, ctype).await.is_ok() {
                clip.is_cloud = true;
                let remote_idx_key = format!("{}/voices/index.json", remote_inst);
                let mut remote_manifest = client
                    .get_bytes(&remote_idx_key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|b| serde_json::from_slice::<VoiceManifest>(&b).ok())
                    .unwrap_or_default();
                remote_manifest.updated_at = now;
                remote_manifest.clips.insert(0, clip.clone());
                if let Ok(data) = serde_json::to_vec_pretty(&remote_manifest) {
                    let _ = client
                        .put_bytes(&remote_idx_key, data, "application/json; charset=utf-8")
                        .await;
                }
            }
        }
    }

    let mut local_manifest = load_local_voice_manifest(app, &instance_id);
    local_manifest.updated_at = now;
    local_manifest.clips.retain(|c| c.file_name != clip.file_name);
    local_manifest.clips.insert(0, clip.clone());
    let _ = save_local_voice_manifest(app, &instance_id, &local_manifest);

    let _ = app.emit(
        "voices-changed",
        serde_json::json!({ "instanceId": instance_id }),
    );

    Ok(VoiceCaptureResult { instance_id, clip })
}

#[command]
pub async fn capture_voice_replay(
    app: AppHandle,
    active_instance_id: String,
) -> Result<VoiceCaptureResult, String> {
    let instance_id = resolve_target_instance_id(&active_instance_id)?;
    let cfg = webdav::load_webdav_config(&app);
    let secs = (cfg.voice_replay_seconds.clamp(5, 30)) as usize;
    let want_samples = (SAMPLE_RATE as usize) * CHANNELS * secs;

    let raw = {
        let guard = audio_state()
            .lock()
            .map_err(|_| "音频缓冲锁异常".to_string())?;
        let total = guard.ring.len();
        let skip = total.saturating_sub(want_samples);
        guard.ring.iter().skip(skip).copied().collect::<Vec<f32>>()
    };

    if raw.len() < (SAMPLE_RATE as usize) * CHANNELS / 4 && !cfg.voice_replay_buffer_enabled {
        return Err(
            "未开启「后台常驻语音回溯缓冲」：请使用「起止录制」快捷键按需录制台词，或在「设置 → 云端与媒体」中开启常驻回溯缓冲"
                .into(),
        );
    }

    finalize_and_store_voice(&app, instance_id, raw).await
}

#[command]
pub async fn toggle_voice_recording(
    app: AppHandle,
    active_instance_id: String,
) -> Result<VoiceToggleResult, String> {
    let instance_id = resolve_target_instance_id(&active_instance_id)?;
    let is_recording = audio_state()
        .lock()
        .map(|g| g.manual_recording.is_some())
        .map_err(|_| "音频缓冲锁异常".to_string())?;

    if !is_recording {
        #[cfg(target_os = "macos")]
        {
            if unsafe { sck_is_capturing() == 0 } {
                let _ = try_start_sck_for_running()?;
                for _ in 0..16 {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    if unsafe { sck_is_capturing() != 0 } {
                        break;
                    }
                }
            }
        }
        {
            let mut guard = audio_state()
                .lock()
                .map_err(|_| "音频缓冲锁异常".to_string())?;
            guard.manual_recording = Some(Vec::with_capacity((SAMPLE_RATE as usize) * CHANNELS * 10));
            guard.external_stop_until = 0;
        }
        let _ = app.emit(
            "voice-recording-state",
            serde_json::json!({ "recording": true, "instanceId": instance_id }),
        );
        return Ok(VoiceToggleResult {
            recording: true,
            capture: None,
        });
    }

    let raw = {
        let mut guard = audio_state()
            .lock()
            .map_err(|_| "音频缓冲锁异常".to_string())?;
        guard.manual_recording.take().unwrap_or_default()
    };

    // 若未开启常驻回溯缓冲，停止录制瞬间立刻释放 ScreenCaptureKit 流，消除菜单栏共享提示
    if !webdav::load_webdav_config(&app).voice_replay_buffer_enabled {
        #[cfg(target_os = "macos")]
        unsafe {
            sck_stop_game_audio_capture();
        }
        if let Ok(mut guard) = audio_state().lock() {
            guard.ring.clear();
            guard.active_instance_id = None;
        }
    }

    let _ = app.emit(
        "voice-recording-state",
        serde_json::json!({ "recording": false, "instanceId": instance_id }),
    );
    let res = finalize_and_store_voice(&app, instance_id, raw).await?;
    Ok(VoiceToggleResult {
        recording: false,
        capture: Some(res),
    })
}

#[command]
pub fn get_voice_recording_state() -> bool {
    audio_state()
        .lock()
        .map(|g| g.manual_recording.is_some())
        .unwrap_or(false)
}

#[command]
pub async fn list_instance_voices(
    app: AppHandle,
    instance_id: String,
) -> Result<Vec<VoiceClipItem>, String> {
    if instance_id.trim().is_empty() {
        return Ok(Vec::new());
    }
    let dir = voice_local_dir(&app, &instance_id);
    let mut map: std::collections::HashMap<String, VoiceClipItem> =
        std::collections::HashMap::new();

    for mut c in load_local_voice_manifest(&app, &instance_id).clips {
        let p = dir.join(&c.file_name);
        c.has_local = p.is_file();
        c.file_path = if c.has_local {
            p.to_string_lossy().into_owned()
        } else {
            String::new()
        };
        map.insert(c.file_name.clone(), c);
    }

    if let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) {
        if cfg.voice_cloud_enabled {
            let inst_name = storage::find_instance_name(&app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_idx = format!("{}/voices/index.json", remote_inst);
            if let Ok(Some(bytes)) = client.get_bytes(&remote_idx).await {
                if let Ok(manifest) = serde_json::from_slice::<VoiceManifest>(&bytes) {
                    for mut c in manifest.clips {
                        let local_p = dir.join(&c.file_name);
                        c.is_cloud = true;
                        c.has_local = local_p.is_file();
                        c.file_path = if c.has_local {
                            local_p.to_string_lossy().into_owned()
                        } else {
                            String::new()
                        };
                        map.insert(c.file_name.clone(), c);
                    }
                }
            }
        }
    }

    let mut list: Vec<VoiceClipItem> = map.into_values().collect();
    list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(list)
}

#[command]
pub async fn resolve_voice_audio(
    app: AppHandle,
    instance_id: String,
    file_name: String,
) -> Result<String, String> {
    if file_name.is_empty() || file_name.contains('/') || file_name.contains('\\') {
        return Err("无效的语音文件名".into());
    }
    let local_path = voice_local_dir(&app, &instance_id).join(&file_name);
    if local_path.is_file() {
        return Ok(local_path.to_string_lossy().into_owned());
    }
    let Some((client, _)) = WebDavClient::from_app(&app)? else {
        return Err("本地缓存不存在且未启用 WebDAV".into());
    };
    let inst_name =
        storage::find_instance_name(&app, &instance_id).unwrap_or_else(|| "Game".to_string());
    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &inst_name)
        .await;
    let remote_audio = format!("{}/voices/{}", remote_inst, file_name);
    let ok = client.download_to_file(&remote_audio, &local_path).await?;
    if !ok {
        return Err(format!("云端未找到语音文件: {}", file_name));
    }
    Ok(local_path.to_string_lossy().into_owned())
}

#[command]
pub async fn update_voice_metadata(
    app: AppHandle,
    instance_id: String,
    file_name: String,
    character_name: String,
    text_note: String,
) -> Result<(), String> {
    let mut local_manifest = load_local_voice_manifest(&app, &instance_id);
    for c in &mut local_manifest.clips {
        if c.file_name == file_name {
            c.character_name = character_name.trim().to_string();
            c.text_note = text_note.trim().to_string();
        }
    }
    let _ = save_local_voice_manifest(&app, &instance_id, &local_manifest);

    if let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) {
        if cfg.voice_cloud_enabled {
            let inst_name = storage::find_instance_name(&app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_idx = format!("{}/voices/index.json", remote_inst);
            if let Ok(Some(bytes)) = client.get_bytes(&remote_idx).await {
                if let Ok(mut remote_manifest) = serde_json::from_slice::<VoiceManifest>(&bytes) {
                    for c in &mut remote_manifest.clips {
                        if c.file_name == file_name {
                            c.character_name = character_name.trim().to_string();
                            c.text_note = text_note.trim().to_string();
                        }
                    }
                    remote_manifest.updated_at = now_unix_secs();
                    if let Ok(data) = serde_json::to_vec_pretty(&remote_manifest) {
                        let _ = client
                            .put_bytes(&remote_idx, data, "application/json; charset=utf-8")
                            .await;
                    }
                }
            }
        }
    }
    Ok(())
}

#[command]
pub async fn delete_instance_voice(
    app: AppHandle,
    instance_id: String,
    file_name: String,
) -> Result<(), String> {
    if file_name.is_empty() || file_name.contains('/') || file_name.contains('\\') {
        return Err("无效的语音文件名".into());
    }
    let local_path = voice_local_dir(&app, &instance_id).join(&file_name);
    let _ = fs::remove_file(&local_path);

    let mut local_manifest = load_local_voice_manifest(&app, &instance_id);
    local_manifest.clips.retain(|c| c.file_name != file_name);
    let _ = save_local_voice_manifest(&app, &instance_id, &local_manifest);

    if let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) {
        if cfg.voice_cloud_enabled {
            let inst_name = storage::find_instance_name(&app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_audio = format!("{}/voices/{}", remote_inst, file_name);
            client.delete(&remote_audio).await?;

            let remote_idx = format!("{}/voices/index.json", remote_inst);
            if let Ok(Some(bytes)) = client.get_bytes(&remote_idx).await {
                if let Ok(mut remote_manifest) = serde_json::from_slice::<VoiceManifest>(&bytes) {
                    remote_manifest.clips.retain(|c| c.file_name != file_name);
                    remote_manifest.updated_at = now_unix_secs();
                    if let Ok(data) = serde_json::to_vec_pretty(&remote_manifest) {
                        let _ = client
                            .put_bytes(&remote_idx, data, "application/json; charset=utf-8")
                            .await;
                    }
                }
            }
        }
    }
    Ok(())
}
