use core_foundation::base::TCFType;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::{CFNumber, CFNumberRef};
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use core_graphics::access::ScreenCaptureAccess;
use core_graphics::geometry::CGRect;
use core_graphics::image::CGImage;
use core_graphics::sys::CGImageRef;
use core_graphics::window::{
    copy_window_info, create_image, kCGNullWindowID, kCGWindowImageBestResolution,
    kCGWindowImageBoundsIgnoreFraming, kCGWindowListOptionIncludingWindow,
    kCGWindowListOptionOnScreenOnly,
};
use foreign_types_shared::ForeignType;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::path::BaseDirectory;
use tauri::{command, AppHandle, Emitter, Manager};

use crate::runner::{expand_tilde, get_running_instances, TrackedInstance};
use crate::storage;
use crate::webdav::{self, WebDavClient};

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];
const SCREENSHOTS_DIR_NAME: &str = "screen_shots";
const MIN_CAPTURE_WINDOW_WIDTH: f64 = 200.0;
const MIN_CAPTURE_WINDOW_HEIGHT: f64 = 150.0;

fn is_substantive_window_size(width: f64, height: f64) -> bool {
    width >= MIN_CAPTURE_WINDOW_WIDTH && height >= MIN_CAPTURE_WINDOW_HEIGHT
}

// 系统级窗口 owner（含中文系统下的本地化名称与录屏/状态角标进程）
const SYSTEM_OWNERS: &[&str] = &[
    "Dock",
    "程序坞",
    "Wallpaper",
    "桌面",
    "WindowManager",
    "Window Server",
    "WindowServer",
    "TextInputMenuAgent",
    "ControlCenter",
    "控制中心",
    "Notification Center",
    "通知中心",
    "screencaptureui",
    "ScreenCaptureUI",
    "StatusIndicator",
    "SystemUIServer",
    "replayd",
    "ReplayKit",
    "Spotlight",
    "聚焦",
    "loginwindow",
    "universalAccessAuthWarn",
];

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static CGRectNull: CGRect;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageDestinationCreateWithURL(
        url: core_foundation::url::CFURLRef,
        type_: CFStringRef,
        count: std::os::raw::c_ulong,
        options: CFDictionaryRef,
    ) -> *mut c_void;
    fn CGImageDestinationAddImage(
        dest: *mut c_void,
        image: CGImageRef,
        options: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(dest: *mut c_void) -> std::os::raw::c_int;
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotInfo {
    pub file_name: String,
    pub file_path: String,
    pub thumb_path: Option<String>,
    pub time: u64,
    pub is_cloud: bool,
    pub has_local_original: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalCaptureResult {
    pub instance_id: Option<String>,
    pub screenshot: ScreenshotInfo,
}

#[derive(Clone)]
struct WindowInfo {
    id: u32,
    owner: String,
    /// 窗口宿主进程 pid（私有键 kCGWindowOwnerPID，长期稳定）
    pid: u32,
    bounds: CGRect,
    area: f64,
    layer: i64,
}

/// 计算截图保存目录（只解析路径，不创建目录；供列表读取使用）：
/// - 用户自定义根目录非空 → 该目录
/// - 否则 → 实例所在文件夹/screen_shots
fn resolve_screenshot_dir(executable_path: &str, custom_root_dir: &str) -> Result<PathBuf, String> {
    let custom = custom_root_dir.trim();
    if !custom.is_empty() {
        let dir = expand_tilde(custom);
        if dir == Path::new("/") {
            return Err("截图根目录不能为系统根目录 /".into());
        }
        return Ok(dir);
    }

    let exe = executable_path.trim();
    if exe.is_empty() {
        return Err("请先设置实例的可执行文件路径，或在截图中启用自定义存放路径".into());
    }
    let exe_path = expand_tilde(exe);
    let parent = exe_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && p.as_os_str() != "/")
        .ok_or_else(|| "无法解析实例所在文件夹".to_string())?;
    Ok(parent.join(SCREENSHOTS_DIR_NAME))
}

/// 截图保存目录（不存在则创建；仅供实际写入截图时调用）
fn instance_screenshot_dir(executable_path: &str, custom_root_dir: &str) -> Result<PathBuf, String> {
    let dir = resolve_screenshot_dir(executable_path, custom_root_dir)?;
    fs::create_dir_all(&dir)
        .map_err(|e| format!("创建截图目录失败: {}（目录: {}）", e, dir.display()))?;
    Ok(dir)
}

fn list_on_screen_windows() -> Result<Vec<WindowInfo>, String> {
    let array = copy_window_info(kCGWindowListOptionOnScreenOnly, kCGNullWindowID)
        .ok_or_else(|| "枚举窗口列表失败".to_string())?;

    let mut windows = Vec::new();
    for value in array.get_all_values() {
        let dict: CFDictionary =
            unsafe { CFDictionary::wrap_under_get_rule(value as CFDictionaryRef) };
        let (keys, values) = dict.get_keys_and_values();

        let mut id: u32 = 0;
        let mut owner = String::new();
        let mut on_screen = true;
        let mut layer: i64 = 0;
        let mut window_pid: u32 = 0;
        let mut bounds: CGRect = Default::default();

        for (k, v) in keys.iter().zip(values.iter()) {
            let key_name = unsafe { CFString::wrap_under_get_rule(*k as CFStringRef) }.to_string();
            match key_name.as_str() {
                "kCGWindowNumber" => {
                    let num = unsafe { CFNumber::wrap_under_get_rule(*v as CFNumberRef) };
                    id = num.to_i64().unwrap_or(0) as u32;
                }
                "kCGWindowOwnerName" => {
                    owner = unsafe { CFString::wrap_under_get_rule(*v as CFStringRef) }.to_string();
                }
                "kCGWindowIsOnscreen" => {
                    let num = unsafe { CFNumber::wrap_under_get_rule(*v as CFNumberRef) };
                    on_screen = num.to_i64() == Some(1);
                }
                "kCGWindowLayer" => {
                    let num = unsafe { CFNumber::wrap_under_get_rule(*v as CFNumberRef) };
                    layer = num.to_i64().unwrap_or(0);
                }
                "kCGWindowOwnerPID" => {
                    let num = unsafe { CFNumber::wrap_under_get_rule(*v as CFNumberRef) };
                    window_pid = num.to_i64().unwrap_or(0) as u32;
                }
                "kCGWindowBounds" => {
                    let bdict: CFDictionary =
                        unsafe { CFDictionary::wrap_under_get_rule(*v as CFDictionaryRef) };
                    if let Some(rect) = CGRect::from_dict_representation(&bdict) {
                        bounds = rect;
                    }
                }
                _ => {}
            }
        }

        let area = bounds.size.width * bounds.size.height;
        if id != 0
            && on_screen
            && is_substantive_window_size(bounds.size.width, bounds.size.height)
        {
            windows.push(WindowInfo {
                id,
                owner,
                pid: window_pid,
                bounds,
                area,
                layer,
            });
        }
    }
    Ok(windows)
}

fn direct_mode_owner_hints(executable_path: &str) -> Vec<String> {
    let mut hints = Vec::new();
    let path = Path::new(executable_path);
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        hints.push(stem.to_string());
    }
    if executable_path.trim_end_matches('/').ends_with(".app") {
        let macos_dir = path.join("Contents/MacOS");
        if let Ok(entries) = fs::read_dir(&macos_dir) {
            for entry in entries.flatten() {
                if entry.path().is_file() {
                    if let Some(stem) = entry.path().file_stem().and_then(|s| s.to_str()) {
                        hints.push(stem.to_string());
                    }
                }
            }
        }
    }
    hints.dedup();
    hints
}

fn pick_largest(windows: &[&WindowInfo]) -> Option<WindowInfo> {
    windows
        .iter()
        .copied()
        .max_by(|a, b| a.area.partial_cmp(&b.area).unwrap_or(std::cmp::Ordering::Equal))
        .cloned()
}

/// 按运行模式严格匹配游戏窗口（优先按游戏进程树匹配窗口宿主进程，其次 owner 匹配，不做兜底）
fn select_window_strict(run_mode: &str, executable_path: &str) -> Option<WindowInfo> {
    let windows = list_on_screen_windows().ok()?;
    let foreign: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| !w.owner.eq_ignore_ascii_case("AsumiGal"))
        .collect();

    // 1) 最可靠：窗口宿主进程属于本实例游戏进程树（自身/子孙/祖先，覆盖 Cider 宿主绘窗场景）
    if !matches!(run_mode, "parallels") && !executable_path.trim().is_empty() {
        let pids = crate::runner::find_game_process_pids(run_mode, executable_path);
        if !pids.is_empty() {
            let pid_match: Vec<&WindowInfo> = foreign
                .iter()
                .copied()
                .filter(|w| pids.contains(&w.pid))
                .collect();
            if let Some(w) = pick_largest(&pid_match) {
                return Some(w);
            }
        }
    }

    // 2) owner 名称匹配
    let matches: Vec<&WindowInfo> = match run_mode {
        "parallels" => foreign
            .iter()
            .copied()
            .filter(|w| w.owner.to_lowercase().contains("parallels"))
            .collect(),
        "direct" => {
            let hints = direct_mode_owner_hints(executable_path);
            if hints.is_empty() {
                Vec::new()
            } else {
                foreign
                    .iter()
                    .copied()
                    .filter(|w| hints.iter().any(|h| w.owner.eq_ignore_ascii_case(h)))
                    .collect()
            }
        }
        _ => foreign
            .iter()
            .copied()
            .filter(|w| {
                let o = w.owner.to_lowercase();
                o.contains("crossover") || o.contains("cider")
            })
            .collect(),
    };

    pick_largest(&matches)
}

/// 宽松匹配：先 owner 匹配，找不到则兜底取最大的普通应用窗口
fn select_target_window(run_mode: &str, executable_path: &str) -> Result<WindowInfo, String> {
    if let Some(w) = select_window_strict(run_mode, executable_path) {
        return Ok(w);
    }

    let windows = list_on_screen_windows()?;
    let fallback: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| {
            !w.owner.eq_ignore_ascii_case("AsumiGal")
                && w.layer == 0
                && !SYSTEM_OWNERS.contains(&w.owner.as_str())
        })
        .collect();

    pick_largest(&fallback).ok_or_else(|| {
        "未找到可截取的游戏窗口。请确认游戏窗口当前可见；如果游戏处于全屏且位于其他桌面/空间，请先切换到该窗口再截图".to_string()
    })
}

/// 选择当前屏幕焦点应用窗口：CGWindowList 按 z 序（前→后）返回，
/// 取第一个普通应用窗口（排除 AsumiGal 自身与系统窗口）
fn select_focused_window() -> Result<WindowInfo, String> {
    let windows = list_on_screen_windows()?;
    // 优先普通应用窗口（z 序最靠前）
    for w in &windows {
        if w.owner.eq_ignore_ascii_case("AsumiGal") || SYSTEM_OWNERS.contains(&w.owner.as_str()) {
            continue;
        }
        if w.layer != 0 {
            continue;
        }
        return Ok(w.clone());
    }
    // 兜底：部分远程/游戏窗口层级非 0，放宽层级限制
    for w in &windows {
        if w.owner.eq_ignore_ascii_case("AsumiGal") || SYSTEM_OWNERS.contains(&w.owner.as_str()) {
            continue;
        }
        if w.layer > 10 {
            continue;
        }
        return Ok(w.clone());
    }
    Err("未找到可截取的前景应用窗口，请确认目标应用窗口当前可见".to_string())
}

// 每次会话最多弹一次系统授权框（macOS 授权后当前进程 preflight 仍为 false，必须重启才生效），
// 否则每次截屏都 request() 会形成「弹框→授权→重启→再弹框」的死循环
static CAPTURE_PROMPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 未授权时返回提示文案（会话内最多弹一次系统框）；返回 None 表示 preflight 通过，
/// 或授权情况无法确定——此时应直接尝试截屏，用实际结果判断（preflight 并不可靠）
fn screen_capture_permission_hint() -> Option<String> {
    if ScreenCaptureAccess.preflight() {
        return None;
    }
    if CAPTURE_PROMPTED
        .compare_exchange(false, true, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
        .is_err()
    {
        return Some("尚未授予屏幕录制权限：请在「系统设置 → 隐私与安全性 → 屏幕录制」中允许 AsumiGal，然后重启应用".into());
    }
    if ScreenCaptureAccess.request() {
        return None;
    }
    Some("需要屏幕录制权限：请在「系统设置 → 隐私与安全性 → 屏幕录制」中允许 AsumiGal，然后重启应用".into())
}

fn with_permission_hint(msg: String) -> String {
    match screen_capture_permission_hint() {
        Some(h) => format!("{}（{}）", msg, h),
        None => msg,
    }
}

/// 判断捕获结果是否为空白画面（整幅接近全黑），这通常意味着没有屏幕录制权限
fn image_looks_blank(image: &CGImage) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetDataProvider(image: CGImageRef) -> *mut c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CGDataProviderCopyData(provider: *mut c_void) -> core_foundation::data::CFDataRef;
    }

    unsafe {
        let provider = CGImageGetDataProvider(image.as_ptr());
        if provider.is_null() {
            return true;
        }
        let data = CGDataProviderCopyData(provider);
        if data.is_null() {
            return true;
        }
        let data = core_foundation::data::CFData::wrap_under_create_rule(data);
        let bytes = data.bytes();
        let bpp = ((image.bits_per_pixel() / 8) as usize).max(1);
        if bytes.len() < bpp {
            return true;
        }
        let step = bpp * 97; // 质数步长抽样，避开行对齐规律
        let mut i = 0usize;
        while i + 3 < bytes.len() {
            if bytes[i] > 3 || bytes[i + 1] > 3 || bytes[i + 2] > 3 {
                return false;
            }
            i += step;
        }
        true
    }
}

fn save_png_image(image: &CGImage, out_path: &Path) -> Result<(), String> {
    if image.width() == 0 || image.height() == 0 {
        return Err("捕获到的图像为空".into());
    }
    let url = CFURL::from_path(out_path, false)
        .ok_or_else(|| "无法为截图文件创建 URL".to_string())?;
    let png_type = CFString::new("public.png");
    let dest = unsafe {
        CGImageDestinationCreateWithURL(
            url.as_concrete_TypeRef(),
            png_type.as_concrete_TypeRef(),
            1,
            std::ptr::null_mut(),
        )
    };
    if dest.is_null() {
        return Err("创建 PNG 编码器失败".into());
    }
    let ok = unsafe {
        CGImageDestinationAddImage(dest, image.as_ptr(), std::ptr::null_mut());
        CGImageDestinationFinalize(dest)
    };
    if ok == 0 {
        return Err("写入 PNG 文件失败".into());
    }
    Ok(())
}

fn timestamp_string() -> String {
    Command::new("date")
        .arg("+%Y%m%d_%H%M%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            secs.to_string()
        })
}

fn next_file_path(dir: &Path) -> PathBuf {
    let ts = timestamp_string();
    let base = format!("Screenshot_{}", ts);
    let mut candidate = dir.join(format!("{}.png", base));
    let mut counter = 1u32;
    while candidate.exists() {
        counter += 1;
        candidate = dir.join(format!("{}_{}.png", base, counter));
    }
    candidate
}

/// 使用 BestResolution 捕获窗口原生高分屏渲染缓冲：
/// 优先传 CGRectNull + kCGWindowImageBoundsIgnoreFraming，避免点坐标取整与阴影边框；
/// 若某些窗口无法通过 CGRectNull 捕获，则回退到显式 target.bounds + BestResolution。
fn capture_window_cgimage(target: &WindowInfo) -> Option<CGImage> {
    if let Some(img) = create_image(
        unsafe { CGRectNull },
        kCGWindowListOptionIncludingWindow,
        target.id,
        kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution,
    ) {
        if img.width() > 0 && img.height() > 0 {
            return Some(img);
        }
    }
    create_image(
        target.bounds,
        kCGWindowListOptionIncludingWindow,
        target.id,
        kCGWindowImageBestResolution,
    )
}

/// 供语音模块（ScreenCaptureKit）解析正在运行游戏实例的窗口 ID、PID 列表与宿主名
pub(crate) fn find_capture_target_for_audio(
    instance: &TrackedInstance,
) -> Option<(u32, Vec<i32>, String)> {
    let mut pids: Vec<i32> = instance.real_pids.iter().map(|&p| p as i32).collect();
    if let Ok(target) = select_target_for_instance(instance) {
        if target.pid != 0 && !pids.contains(&(target.pid as i32)) {
            pids.push(target.pid as i32);
        }
        return Some((target.id, pids, target.owner));
    }
    if !pids.is_empty() {
        return Some((0, pids, String::new()));
    }
    None
}

fn screenshot_cache_root(app: &AppHandle) -> PathBuf {
    app.path()
        .resolve("cloud_cache/screenshots", BaseDirectory::AppCache)
        .unwrap_or_else(|_| std::env::temp_dir().join("asumigal_cloud_screenshots"))
}

fn instance_cache_dirs(app: &AppHandle, instance_id: &str) -> (PathBuf, PathBuf) {
    let root = screenshot_cache_root(app).join(webdav::short_instance_id(instance_id));
    (root.join("thumbs"), root.join("originals"))
}

fn thumb_file_name(file_name: &str) -> String {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    format!("{}.jpg", stem)
}

/// 生成 640px 宽 JPEG 缩略图（~35KB，供画廊秒开与云端同步）
fn generate_jpeg_thumbnail(src_image: &Path, dest_jpg: &Path) -> Option<PathBuf> {
    if dest_jpg.is_file() {
        return Some(dest_jpg.to_path_buf());
    }
    if let Some(parent) = dest_jpg.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = dest_jpg.with_extension("thumb.tmp.jpg");
    let status = Command::new("/usr/bin/sips")
        .args(["-Z", "640", "-s", "format", "jpeg", "-s", "formatOptions", "82"])
        .arg(src_image)
        .arg("--out")
        .arg(&tmp)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if status.success() && tmp.is_file() {
        if fs::rename(&tmp, dest_jpg).is_ok() {
            return Some(dest_jpg.to_path_buf());
        }
    }
    let _ = fs::remove_file(&tmp);
    None
}

/// 按 LRU（mtime 最旧优先）修剪本地高清原图热缓存，确保总占用不超过 limit_mb
fn prune_screenshot_originals_cache(cache_root: &Path, limit_mb: u64) {
    let limit_bytes = limit_mb.saturating_mul(1024 * 1024);
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;

    if let Ok(inst_dirs) = fs::read_dir(cache_root) {
        for inst_entry in inst_dirs.flatten() {
            let orig_dir = inst_entry.path().join("originals");
            if !orig_dir.is_dir() {
                continue;
            }
            if let Ok(entries) = fs::read_dir(&orig_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    if let Ok(meta) = entry.metadata() {
                        let len = meta.len();
                        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                        total = total.saturating_add(len);
                        files.push((p, len, mtime));
                    }
                }
            }
        }
    }

    if total <= limit_bytes {
        return;
    }
    files.sort_by_key(|(_, _, t)| *t);
    for (p, len, _) in files {
        if total <= limit_bytes {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 从文件名 Screenshot_YYYYMMDD_HHMMSS.png 解析时间戳，用于云端文件排序兜底
fn parse_screenshot_name_timestamp(file_name: &str) -> u64 {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let rest = stem.strip_prefix("Screenshot_").unwrap_or(stem);
    let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).take(14).collect();
    if digits.len() >= 14 {
        let y: i64 = digits[0..4].parse().unwrap_or(2026);
        let m: i64 = digits[4..6].parse().unwrap_or(1);
        let d: i64 = digits[6..8].parse().unwrap_or(1);
        let hh: i64 = digits[8..10].parse().unwrap_or(0);
        let mm: i64 = digits[10..12].parse().unwrap_or(0);
        let ss: i64 = digits[12..14].parse().unwrap_or(0);
        // 近似顺序值（仅用于缺失 mtime 时的倒序排列）
        let days = (y - 1970) * 365 + (m - 1) * 30 + (d - 1);
        return (days * 86400 + hh * 3600 + mm * 60 + ss).max(0) as u64;
    }
    0
}

fn content_type_for_image(file_name: &str) -> &'static str {
    match Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

/// 异步将刚截取的 PNG + 缩略图上传至统一 WebDAV，并按策略释放/缓存本地原图
fn spawn_cloud_screenshot_upload(
    app: AppHandle,
    instance_id: String,
    local_file_path: PathBuf,
    file_name: String,
    thumb_path: Option<PathBuf>,
) {
    if instance_id.trim().is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) else {
            return;
        };
        if !cfg.screenshot_cloud_enabled {
            return;
        }
        let inst_name = storage::find_instance_name(&app, &instance_id)
            .unwrap_or_else(|| "Game".to_string());
        let remote_inst = client
            .resolve_instance_remote_dir(&instance_id, &inst_name)
            .await;
        let remote_img = format!("{}/screenshots/{}", remote_inst, file_name);
        let ctype = content_type_for_image(&file_name);

        if let Err(e) = client.put_file(&remote_img, &local_file_path, ctype).await {
            eprintln!("[AsumiGal] 截图上传 WebDAV 失败 ({}): {}", file_name, e);
            return;
        }

        let (thumbs_dir, originals_dir) = instance_cache_dirs(&app, &instance_id);
        let final_thumb = thumb_path.or_else(|| {
            let dest = thumbs_dir.join(thumb_file_name(&file_name));
            generate_jpeg_thumbnail(&local_file_path, &dest)
        });
        if let Some(tp) = final_thumb.as_ref() {
            let remote_thumb = format!(
                "{}/screenshots/.thumbs/{}",
                remote_inst,
                thumb_file_name(&file_name)
            );
            let _ = client.put_file(&remote_thumb, tp, "image/jpeg").await;
        }

        // 按保留策略处理本地原图
        match cfg.screenshot_retention.as_str() {
            "release_after_upload" => {
                let _ = fs::remove_file(&local_file_path);
            }
            "keep_cache_mb" => {
                if fs::create_dir_all(&originals_dir).is_ok() {
                    let cached = originals_dir.join(&file_name);
                    if fs::rename(&local_file_path, &cached).is_err() {
                        if fs::copy(&local_file_path, &cached).is_ok() {
                            let _ = fs::remove_file(&local_file_path);
                        }
                    }
                    prune_screenshot_originals_cache(
                        &screenshot_cache_root(&app),
                        cfg.screenshot_cache_mb,
                    );
                }
            }
            _ => {
                // "keep_all": 保留本地与云端两份原图
            }
        }

        let _ = app.emit(
            "screenshots-cloud-updated",
            serde_json::json!({ "instanceId": instance_id }),
        );
    });
}

fn capture_to_file(
    app: &AppHandle,
    instance_id: &str,
    target: &WindowInfo,
    dir: &Path,
) -> Result<ScreenshotInfo, String> {
    let out_path = next_file_path(dir);
    // 仅在授权状态不确定时才做「全黑图」检测：该检测会整幅拷贝图像数据，较占内存
    let permission_ok = ScreenCaptureAccess.preflight();
    let image = capture_window_cgimage(target).ok_or_else(|| {
        with_permission_hint("窗口捕获失败，窗口可能已隐藏或位于其他桌面/空间".to_string())
    })?;
    if !permission_ok && image_looks_blank(&image) {
        return Err(with_permission_hint(format!(
            "截取到空白画面（{}），窗口可能已最小化、被遮挡，或未授予屏幕录制权限",
            target.owner
        )));
    }
    save_png_image(&image, &out_path)?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = out_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let thumb_path = if !instance_id.trim().is_empty() {
        let (thumbs_dir, _) = instance_cache_dirs(app, instance_id);
        let dest = thumbs_dir.join(thumb_file_name(&file_name));
        generate_jpeg_thumbnail(&out_path, &dest)
    } else {
        None
    };

    if !instance_id.trim().is_empty() {
        spawn_cloud_screenshot_upload(
            app.clone(),
            instance_id.to_string(),
            out_path.clone(),
            file_name.clone(),
            thumb_path.clone(),
        );
    }

    Ok(ScreenshotInfo {
        file_name,
        file_path: out_path.to_string_lossy().into_owned(),
        thumb_path: thumb_path.map(|p| p.to_string_lossy().into_owned()),
        time,
        is_cloud: false,
        has_local_original: true,
    })
}

/// 按实例配置选择截屏目标窗口（游戏程序 / 当前焦点应用）
fn select_target_for_instance(instance: &TrackedInstance) -> Result<WindowInfo, String> {
    // 优先按追踪到的真实游戏进程匹配窗口（覆盖 Loader 场景）
    if !instance.real_pids.is_empty() {
        if let Ok(windows) = list_on_screen_windows() {
            let matched: Vec<&WindowInfo> = windows
                .iter()
                .filter(|w| instance.real_pids.contains(&w.pid))
                .collect();
            if let Some(w) = pick_largest(&matched) {
                return Ok(w);
            }
        }
    }
    let result = if instance.screenshot_target.trim() == "focused" {
        select_focused_window()
    } else {
        select_target_window(&instance.run_mode, &instance.game_exe)
    };
    result.map_err(with_permission_hint)
}

/// 找出窗口实际所属的运行中实例。
///
/// 依次按「真实追踪 pid → 进程树 → 严格窗口匹配」三层判定，**只有在该层能唯一确定归属时才返回**，
/// 避免多个实例共用同名可执行文件 / 同一 wine 会话时，按「第一个命中」误判到别的实例目录。
fn find_instance_for_window(instances: &[TrackedInstance], window: &WindowInfo) -> Option<TrackedInstance> {
    // 第一层：窗口宿主进程正是某实例追踪到的真实游戏进程（最可靠）
    if window.pid != 0 {
        let by_real: Vec<&TrackedInstance> = instances
            .iter()
            .filter(|i| i.real_pids.contains(&window.pid))
            .collect();
        if by_real.len() == 1 {
            return Some(by_real[0].clone());
        }
    }

    // 第二层：窗口宿主进程落在该实例的游戏进程树内（覆盖宿主代为绘窗、Loader 等场景）
    if window.pid != 0 {
        let by_tree: Vec<&TrackedInstance> = instances
            .iter()
            .filter(|i| {
                crate::runner::find_game_process_pids(&i.run_mode, &i.game_exe).contains(&window.pid)
            })
            .collect();
        if by_tree.len() == 1 {
            return Some(by_tree[0].clone());
        }
    }

    // 第三层：以各实例「严格窗口匹配」选出的首选窗口为准，唯一命中该窗口才认领
    let by_window: Vec<&TrackedInstance> = instances
        .iter()
        .filter(|i| {
            select_window_strict(&i.run_mode, &i.game_exe)
                .map(|w| w.id == window.id)
                .unwrap_or(false)
        })
        .collect();
    if by_window.len() == 1 {
        return Some(by_window[0].clone());
    }

    None
}

/// 将一次截屏存到指定实例的截图目录（自定义或默认），返回截屏信息
fn do_capture(app: &AppHandle, instance: &TrackedInstance) -> Result<ScreenshotInfo, String> {
    let target = select_target_for_instance(instance)?;
    let dir = instance_screenshot_dir(&instance.game_exe, &instance.screenshot_dir)?;
    capture_to_file(app, &instance.instance_id, &target, &dir)
}

#[command]
pub async fn list_instance_screenshots(
    app: AppHandle,
    instance_id: String,
    executable_path: String,
    custom_screenshot_dir: String,
) -> Result<Vec<ScreenshotInfo>, String> {
    if instance_id.trim().is_empty() {
        return Ok(Vec::new());
    }
    let (thumbs_dir, originals_dir) = instance_cache_dirs(&app, &instance_id);
    let mut map: HashMap<String, ScreenshotInfo> = HashMap::new();

    // 1) 扫描本地原图目录与本地热缓存 originals/
    let mut local_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = resolve_screenshot_dir(&executable_path, &custom_screenshot_dir) {
        if d.is_dir() {
            local_dirs.push(d);
        }
    }
    if originals_dir.is_dir() {
        local_dirs.push(originals_dir.clone());
    }

    for dir in local_dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext_ok = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                    .unwrap_or(false);
                if !ext_ok {
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().into_owned();
                if file_name.starts_with('.') {
                    continue;
                }
                let time = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or_else(|| parse_screenshot_name_timestamp(&file_name));
                let thumb_candidate = thumbs_dir.join(thumb_file_name(&file_name));
                let thumb_path = if thumb_candidate.is_file() {
                    Some(thumb_candidate.to_string_lossy().into_owned())
                } else {
                    None
                };
                map.entry(file_name.clone()).or_insert(ScreenshotInfo {
                    file_name,
                    file_path: path.to_string_lossy().into_owned(),
                    thumb_path,
                    time,
                    is_cloud: false,
                    has_local_original: true,
                });
            }
        }
    }

    // 2) 若开启 WebDAV 截图云端存储，合并远端列表并按需拉取轻量缩略图
    if let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) {
        if cfg.screenshot_cloud_enabled {
            let inst_name = storage::find_instance_name(&app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_shots_dir = format!("{}/screenshots", remote_inst);
            if let Ok(dav_items) = client.propfind(&remote_shots_dir, "1").await {
                for item in dav_items {
                    if item.is_dir || item.name.starts_with('.') {
                        continue;
                    }
                    let ext_ok = Path::new(&item.name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                        .unwrap_or(false);
                    if !ext_ok {
                        continue;
                    }

                    if let Some(existing) = map.get_mut(&item.name) {
                        existing.is_cloud = true;
                        continue;
                    }

                    let local_thumb = thumbs_dir.join(thumb_file_name(&item.name));
                    if !local_thumb.is_file() {
                        let remote_thumb = format!(
                            "{}/screenshots/.thumbs/{}",
                            remote_inst,
                            thumb_file_name(&item.name)
                        );
                        let _ = client.download_to_file(&remote_thumb, &local_thumb).await;
                    }
                    let thumb_str = if local_thumb.is_file() {
                        Some(local_thumb.to_string_lossy().into_owned())
                    } else {
                        None
                    };
                    let time = parse_screenshot_name_timestamp(&item.name);
                    map.insert(
                        item.name.clone(),
                        ScreenshotInfo {
                            file_name: item.name,
                            file_path: thumb_str.clone().unwrap_or_default(),
                            thumb_path: thumb_str,
                            time,
                            is_cloud: true,
                            has_local_original: false,
                        },
                    );
                }
            }
        }
    }

    let mut items: Vec<ScreenshotInfo> = map.into_values().collect();
    items.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| b.file_name.cmp(&a.file_name)));
    Ok(items)
}

/// 点击查看高清大图 / 设为封面 / 打开 Finder 时，确保本地存在高清原图（缺失则从 WebDAV 按需拉取到热缓存）
#[command]
pub async fn resolve_screenshot_hd(
    app: AppHandle,
    instance_id: String,
    executable_path: String,
    custom_screenshot_dir: String,
    file_name: String,
) -> Result<String, String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name == "."
        || file_name == ".."
    {
        return Err("无效的截图文件名".into());
    }

    if let Ok(dir) = resolve_screenshot_dir(&executable_path, &custom_screenshot_dir) {
        let direct = dir.join(&file_name);
        if direct.is_file() {
            return Ok(direct.to_string_lossy().into_owned());
        }
    }

    let (thumbs_dir, originals_dir) = instance_cache_dirs(&app, &instance_id);
    let cached = originals_dir.join(&file_name);
    if cached.is_file() {
        return Ok(cached.to_string_lossy().into_owned());
    }

    let Some((client, cfg)) = WebDavClient::from_app(&app)? else {
        return Err("本地原图不存在且未启用 WebDAV 云端同步".into());
    };
    let inst_name =
        storage::find_instance_name(&app, &instance_id).unwrap_or_else(|| "Game".to_string());
    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &inst_name)
        .await;
    let remote_img = format!("{}/screenshots/{}", remote_inst, file_name);
    let ok = client.download_to_file(&remote_img, &cached).await?;
    if !ok {
        return Err(format!("云端未找到截图原图: {}", file_name));
    }

    // 顺便补齐本地缩略图
    let thumb_dest = thumbs_dir.join(thumb_file_name(&file_name));
    if !thumb_dest.is_file() {
        let _ = generate_jpeg_thumbnail(&cached, &thumb_dest);
    }
    if cfg.screenshot_retention == "keep_cache_mb" {
        prune_screenshot_originals_cache(&screenshot_cache_root(&app), cfg.screenshot_cache_mb);
    }
    Ok(cached.to_string_lossy().into_owned())
}

/// 一键将当前实例本地目录中的已有高清截图批量迁移上传至 WebDAV，并按保留策略释放本地存储
#[command]
pub async fn sync_local_screenshots_to_cloud(
    app: AppHandle,
    instance_id: String,
    executable_path: String,
    custom_screenshot_dir: String,
) -> Result<usize, String> {
    let Some((client, cfg)) = WebDavClient::from_app(&app)? else {
        return Err("请先在「设置 → 云端与媒体」中启用并配置 WebDAV".into());
    };
    let dir = resolve_screenshot_dir(&executable_path, &custom_screenshot_dir)?;
    if !dir.is_dir() {
        return Ok(0);
    }
    let inst_name =
        storage::find_instance_name(&app, &instance_id).unwrap_or_else(|| "Game".to_string());
    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &inst_name)
        .await;
    let (thumbs_dir, originals_dir) = instance_cache_dirs(&app, &instance_id);

    let mut uploaded = 0usize;
    let entries: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("读取本地截图目录失败: {}", e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                    .unwrap_or(false)
        })
        .collect();

    if entries.is_empty() {
        return Ok(0);
    }

    // 预先确保远端目录与缩略图目录已存在（带缓存），并列出已上传文件支持断点续传
    let remote_shots_dir = format!("{}/screenshots", remote_inst);
    let remote_thumbs_dir = format!("{}/screenshots/.thumbs", remote_inst);
    client.ensure_dir_all(&remote_thumbs_dir).await?;

    let existing_remote: std::collections::HashSet<String> = client
        .propfind(&remote_shots_dir, "1")
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_dir)
        .map(|i| i.name)
        .collect();

    let total_count = entries.len();
    for (idx, path) in entries.into_iter().enumerate() {
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let _ = app.emit(
            "screenshots-sync-progress",
            serde_json::json!({
                "instanceId": instance_id,
                "current": idx + 1,
                "total": total_count,
                "fileName": file_name,
            }),
        );

        if !existing_remote.contains(&file_name) {
            let remote_img = format!("{}/{}", remote_shots_dir, file_name);
            client
                .put_file(&remote_img, &path, content_type_for_image(&file_name))
                .await?;
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }

        let thumb_dest = thumbs_dir.join(thumb_file_name(&file_name));
        if let Some(tp) = generate_jpeg_thumbnail(&path, &thumb_dest) {
            let remote_thumb = format!("{}/{}", remote_thumbs_dir, thumb_file_name(&file_name));
            let _ = client.put_file(&remote_thumb, &tp, "image/jpeg").await;
        }

        match cfg.screenshot_retention.as_str() {
            "release_after_upload" => {
                let _ = fs::remove_file(&path);
            }
            "keep_cache_mb" => {
                if fs::create_dir_all(&originals_dir).is_ok() {
                    let cached = originals_dir.join(&file_name);
                    if fs::rename(&path, &cached).is_err() {
                        if fs::copy(&path, &cached).is_ok() {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
            }
            _ => {}
        }
        uploaded += 1;
    }

    if cfg.screenshot_retention == "keep_cache_mb" {
        prune_screenshot_originals_cache(&screenshot_cache_root(&app), cfg.screenshot_cache_mb);
    }

    Ok(uploaded)
}

#[command]
pub fn capture_instance_screenshot(
    app: AppHandle,
    instance_id: String,
    run_mode: String,
    executable_path: String,
    custom_screenshot_dir: String,
    screenshot_target: String,
) -> Result<ScreenshotInfo, String> {
    if executable_path.trim().is_empty() && custom_screenshot_dir.trim().is_empty() {
        return Err("请先设置实例的可执行文件路径，或启用自定义截图存放路径".into());
    }
    let mode = if run_mode.trim().is_empty() {
        "crossover"
    } else {
        run_mode.as_str()
    };
    let target = if screenshot_target.trim() == "focused" {
        select_focused_window().map_err(with_permission_hint)?
    } else {
        select_target_window(mode, &executable_path).map_err(with_permission_hint)?
    };
    let dir = instance_screenshot_dir(&executable_path, &custom_screenshot_dir)?;
    capture_to_file(&app, &instance_id, &target, &dir)
}

/// 全局快捷键截屏：捕获当前屏幕焦点窗口，并根据其实际归属确定实例与保存目录。
///
/// 关键点：保存目录只取决于「焦点窗口实际属于哪个正在运行的实例」，
/// 与实例页当前选中（active）实例无关；因此无需为每个实例反复「刷新截图选项」。
/// 仅当焦点窗口不属于任何运行中实例时，才回退到当前选中实例（且其为「当前焦点应用」模式），
/// 或回退到唯一的运行中实例。
#[command]
pub fn capture_game_screenshot(
    app: AppHandle,
    active_instance_id: String,
    active_run_mode: String,
    active_executable_path: String,
    active_screenshot_dir: String,
    active_screenshot_target: String,
) -> Result<GlobalCaptureResult, String> {
    let _ = active_run_mode;
    let running = get_running_instances();
    let active_focused =
        !active_instance_id.trim().is_empty() && active_screenshot_target.trim() == "focused";

    let focused = select_focused_window().ok();

    // 1) 焦点窗口归属到某个运行中实例 → 始终存入该实例自己的截图目录，并优先取该实例的主游戏窗口
    if let Some(target) = focused.as_ref() {
        if let Some(inst) = find_instance_for_window(&running, target) {
            let capture_target = if inst.screenshot_target.trim() == "focused" {
                target.clone()
            } else {
                select_target_for_instance(&inst).unwrap_or_else(|_| target.clone())
            };
            let dir = instance_screenshot_dir(&inst.game_exe, &inst.screenshot_dir)?;
            let shot = capture_to_file(&app, &inst.instance_id, &capture_target, &dir)?;
            return Ok(GlobalCaptureResult {
                instance_id: Some(inst.instance_id),
                screenshot: shot,
            });
        }
    }

    // 2) 焦点窗口不属于任何运行中实例：
    //    当前选中实例为「当前焦点应用」模式时，存入其目录（用于截取非游戏应用，如浏览器）
    if active_focused {
        if let Some(target) = focused {
            let dir = instance_screenshot_dir(&active_executable_path, &active_screenshot_dir)?;
            let shot = capture_to_file(&app, &active_instance_id, &target, &dir)?;
            return Ok(GlobalCaptureResult {
                instance_id: Some(active_instance_id),
                screenshot: shot,
            });
        }
    }

    // 3) 回退：按运行中实例处理
    if running.is_empty() {
        return Err("当前没有正在运行的实例。请先启动游戏，或到实例页选中一个启用「当前屏幕焦点的应用」截图的实例后重试".into());
    }

    if running.len() == 1 {
        let instance = &running[0];
        let shot = do_capture(&app, instance)?;
        return Ok(GlobalCaptureResult {
            instance_id: Some(instance.instance_id.clone()),
            screenshot: shot,
        });
    }

    // 多个实例同时运行且焦点窗口无法归属：严格匹配各自窗口，恰好一个命中才用
    let mut matched: Vec<(TrackedInstance, WindowInfo)> = Vec::new();
    for instance in &running {
        if let Some(window) = select_window_strict(&instance.run_mode, &instance.game_exe) {
            matched.push((instance.clone(), window));
        }
    }
    match matched.len() {
        0 => Err("未找到正在运行的游戏窗口，请确认游戏窗口当前可见后再试".into()),
        1 => {
            let (instance, target) = matched.remove(0);
            let dir = instance_screenshot_dir(&instance.game_exe, &instance.screenshot_dir)?;
            let shot = capture_to_file(&app, &instance.instance_id, &target, &dir)?;
            Ok(GlobalCaptureResult {
                instance_id: Some(instance.instance_id),
                screenshot: shot,
            })
        }
        _ => Err("有多个游戏实例正在运行，无法确定截屏归属，请到实例详情页手动截屏".into()),
    }
}

#[command]
pub async fn delete_instance_screenshot(
    app: AppHandle,
    instance_id: String,
    executable_path: String,
    custom_screenshot_dir: String,
    file_name: String,
) -> Result<(), String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name == "."
        || file_name == ".."
    {
        return Err("无效的截图文件名".into());
    }

    let mut deleted_any = false;
    if let Ok(dir) = resolve_screenshot_dir(&executable_path, &custom_screenshot_dir) {
        let path = dir.join(&file_name);
        if path.is_file() {
            fs::remove_file(&path).map_err(|e| format!("删除本地截图失败: {}", e))?;
            deleted_any = true;
        }
    }

    let (thumbs_dir, originals_dir) = instance_cache_dirs(&app, &instance_id);
    let cached = originals_dir.join(&file_name);
    if cached.is_file() {
        let _ = fs::remove_file(&cached);
        deleted_any = true;
    }
    let thumb = thumbs_dir.join(thumb_file_name(&file_name));
    if thumb.is_file() {
        let _ = fs::remove_file(&thumb);
    }

    if let Ok(Some((client, cfg))) = WebDavClient::from_app(&app) {
        if cfg.screenshot_cloud_enabled {
            let inst_name = storage::find_instance_name(&app, &instance_id)
                .unwrap_or_else(|| "Game".to_string());
            let remote_inst = client
                .resolve_instance_remote_dir(&instance_id, &inst_name)
                .await;
            let remote_img = format!("{}/screenshots/{}", remote_inst, file_name);
            client.delete(&remote_img).await?;
            let remote_thumb = format!(
                "{}/screenshots/.thumbs/{}",
                remote_inst,
                thumb_file_name(&file_name)
            );
            let _ = client.delete(&remote_thumb).await;
            deleted_any = true;
        }
    }

    if !deleted_any {
        return Err("未找到要删除的截图文件".into());
    }
    Ok(())
}

/// 打开系统设置的「屏幕录制」面板，方便用户授权
#[command]
pub fn open_screen_recording_settings() -> Result<(), String> {
    Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .status()
        .map_err(|e| format!("打开系统设置失败: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_foreign_window_smoke() {
        println!("preflight = {}", ScreenCaptureAccess.preflight());
        let windows = list_on_screen_windows().expect("枚举窗口失败");
        let mut best: Option<WindowInfo> = None;
        for w in &windows {
            if w.owner.eq_ignore_ascii_case("AsumiGal") || SYSTEM_OWNERS.contains(&w.owner.as_str()) {
                continue;
            }
            if w.layer != 0 {
                continue;
            }
            if best.as_ref().map(|b| w.area > b.area).unwrap_or(true) {
                best = Some(w.clone());
            }
        }
        match best {
            None => println!("RESULT: 没有可截的普通窗口"),
            Some(w) => {
                println!(
                    "target: owner={} id={} layer={} area={} pid={} bounds={}x{}+{}+{}",
                    w.owner, w.id, w.layer, w.area, w.pid,
                    w.bounds.size.width, w.bounds.size.height, w.bounds.origin.x, w.bounds.origin.y
                );
                match capture_window_cgimage(&w) {
                    None => println!("RESULT: create_image -> None"),
                    Some(img) => {
                        let out = std::env::temp_dir().join("asumigal_perm_probe.png");
                        let r = save_png_image(&img, &out);
                        let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                        println!(
                            "RESULT: image {}x{}, save={:?}, png_bytes={}, blank={}",
                            img.width(), img.height(), r, size, image_looks_blank(&img)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_substantive_window_filter_rejects_titlebar_pills() {
        // ScreenCaptureKit 左上角录制角标 (~40x24)、细长标题栏覆盖层 (1280x28)、小悬浮徽标 (100x100) 均应被过滤
        assert!(!is_substantive_window_size(40.0, 24.0));
        assert!(!is_substantive_window_size(1280.0, 28.0));
        assert!(!is_substantive_window_size(100.0, 100.0));
        // 正常游戏窗口应被保留
        assert!(is_substantive_window_size(800.0, 600.0));
        assert!(is_substantive_window_size(1280.0, 720.0));
        assert!(is_substantive_window_size(1920.0, 1080.0));
    }

    #[test]
    fn list_windows_smoke() {
        let windows = list_on_screen_windows().expect("枚举窗口失败");
        println!("当前屏幕窗口数: {}", windows.len());
        for w in &windows {
            println!("[{}] owner={} layer={} area={}", w.id, w.owner, w.layer, w.area);
        }
    }
}
