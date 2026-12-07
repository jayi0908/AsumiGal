use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::path::BaseDirectory;
use tauri::{command, AppHandle, Manager};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::runner::expand_tilde;
use crate::webdav::{self, WebDavClient};

const GAME_DIR_SAVE_NAMES: &[&str] = &[
    "savedata",
    "save",
    "saves",
    "savdata",
    "userdata",
    "system_save",
    "save_data",
    "rld_save",
];

const BOTTLE_IGNORE_DIRS: &[&str] = &[
    "microsoft",
    "wine",
    "apple computer",
    "temp",
    "caches",
    "default",
    "intel",
    "nvidia",
    "amd",
    "identities",
    "packages",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedSaveCandidate {
    pub template: String,
    pub resolved_path: String,
    pub file_count: usize,
    pub modified_at: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackupRecord {
    pub id: String,
    pub file_name: String,
    pub created_at: u64,
    pub size_bytes: u64,
    pub file_count: usize,
    pub sha256: String,
    pub device_name: String,
    pub play_time_sec: u64,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SaveManifest {
    pub updated_at: u64,
    pub latest_sha256: String,
    pub backups: Vec<SaveBackupRecord>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSyncStatus {
    /// "in_sync" | "local_newer" | "cloud_newer" | "no_cloud" | "local_empty" | "webdav_disabled" | "unset"
    pub status: String,
    pub resolved_path: String,
    pub local_sha256: String,
    pub local_files: usize,
    pub local_modified: u64,
    pub manifest: SaveManifest,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackupOutcome {
    pub skipped: bool,
    pub message: String,
    pub record: Option<SaveBackupRecord>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DirFingerprint {
    pub sha256: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub latest_mtime: u64,
}

fn should_skip_meta_file(name: &str) -> bool {
    name == ".DS_Store" || name.starts_with("._") || name == "Thumbs.db"
}

/// 展开可移植存档路径模板变量：
/// - `{GAME_DIR}` -> 游戏可执行文件所在目录（自动跟随双盘迁移）
/// - `{BOTTLE_DOCS}` -> `<bottle>/drive_c/users/crossover/Documents`
/// - `{BOTTLE_SAVED_GAMES}` -> `<bottle>/drive_c/users/crossover/Saved Games`
/// - `{BOTTLE_APPDATA}` -> `<bottle>/drive_c/users/crossover/AppData/Roaming`
/// - `{BOTTLE_LOCALAPPDATA}` -> `<bottle>/drive_c/users/crossover/AppData/Local`
pub fn resolve_save_dir(
    template: &str,
    executable_path: &str,
    bottle_path: &str,
) -> Result<PathBuf, String> {
    let raw = template.trim();
    if raw.is_empty() {
        return Err("尚未配置该实例的存档目录".into());
    }
    let game_dir = expand_tilde(executable_path.trim())
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bottle_root = expand_tilde(bottle_path.trim());
    let cx_user = bottle_root.join("drive_c/users/crossover");

    let expanded = raw
        .replace("{GAME_DIR}", &game_dir)
        .replace(
            "{BOTTLE_DOCS}",
            &cx_user.join("Documents").to_string_lossy(),
        )
        .replace(
            "{BOTTLE_SAVED_GAMES}",
            &cx_user.join("Saved Games").to_string_lossy(),
        )
        .replace(
            "{BOTTLE_APPDATA}",
            &cx_user.join("AppData/Roaming").to_string_lossy(),
        )
        .replace(
            "{BOTTLE_LOCALAPPDATA}",
            &cx_user.join("AppData/Local").to_string_lossy(),
        );

    let path = expand_tilde(&expanded);
    if path.as_os_str().is_empty() || path == Path::new("/") {
        return Err("存档目录路径无效".into());
    }
    Ok(path)
}

fn collect_dir_files_sorted(root: &Path) -> Result<Vec<(String, PathBuf, u64, u64)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|e| format!("读取存档目录失败 ({}): {}", dir.display(), e))?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if should_skip_meta_file(&name) {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .map_err(|e| format!("计算相对路径失败: {}", e))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let mtime = meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                out.push((rel, p, size, mtime));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub fn compute_dir_fingerprint(dir: &Path) -> Result<DirFingerprint, String> {
    if !dir.is_dir() {
        return Ok(DirFingerprint {
            sha256: String::new(),
            file_count: 0,
            total_bytes: 0,
            latest_mtime: 0,
        });
    }
    let files = collect_dir_files_sorted(dir)?;
    let mut hasher = Sha256::new();
    let mut total_bytes = 0u64;
    let mut latest_mtime = 0u64;
    let mut buf = [0u8; 16384];

    for (rel, path, size, mtime) in &files {
        hasher.update(rel.as_bytes());
        hasher.update(&[0u8]);
        let mut f = File::open(path)
            .map_err(|e| format!("读取存档文件失败 ({}): {}", path.display(), e))?;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| format!("读取存档内容失败: {}", e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher.update(&[0xffu8]);
        total_bytes = total_bytes.saturating_add(*size);
        if *mtime > latest_mtime {
            latest_mtime = *mtime;
        }
    }

    Ok(DirFingerprint {
        sha256: if files.is_empty() {
            String::new()
        } else {
            hex::encode(hasher.finalize())
        },
        file_count: files.len(),
        total_bytes,
        latest_mtime,
    })
}

pub fn create_zip_from_dir(src_dir: &Path, zip_path: &Path) -> Result<u64, String> {
    if let Some(parent) = zip_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建临时压缩目录失败: {}", e))?;
    }
    let files = collect_dir_files_sorted(src_dir)?;
    let file =
        File::create(zip_path).map_err(|e| format!("创建存档压缩包失败: {}", e))?;
    let mut writer = ZipWriter::new(file);
    let options = FileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);

    for (rel, abs_path, _, _) in files {
        writer
            .start_file(&rel, options)
            .map_err(|e| format!("写入压缩条目失败 ({}): {}", rel, e))?;
        let mut f = File::open(&abs_path)
            .map_err(|e| format!("打开存档文件失败 ({}): {}", abs_path.display(), e))?;
        io::copy(&mut f, &mut writer)
            .map_err(|e| format!("压缩存档文件失败 ({}): {}", rel, e))?;
    }
    writer
        .finish()
        .map_err(|e| format!("完成存档压缩失败: {}", e))?;
    let size = fs::metadata(zip_path).map(|m| m.len()).unwrap_or(0);
    Ok(size)
}

fn safe_rel_path(name: &str) -> Result<PathBuf, String> {
    let p = Path::new(name);
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            _ => return Err(format!("压缩包包含非法路径: {}", name)),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("压缩包包含空路径条目".into());
    }
    Ok(clean)
}

pub fn extract_zip_to_dir(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("打开存档压缩包失败: {}", e))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("存档压缩包损坏或格式无效: {}", e))?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建目标存档目录失败: {}", e))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败: {}", e))?;
        let name = entry.name().to_string();
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        let rel = safe_rel_path(&name)?;
        let out_path = dest_dir.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建子目录失败: {}", e))?;
        }
        let mut out_file =
            File::create(&out_path).map_err(|e| format!("写入恢复文件失败: {}", e))?;
        io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("解压恢复文件失败: {}", e))?;
    }
    Ok(())
}

fn clear_dir_contents(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("读取目录失败: {}", e))?
        .flatten()
    {
        let p = entry.path();
        if p.is_dir() {
            fs::remove_dir_all(&p).map_err(|e| format!("清理旧存档子目录失败: {}", e))?;
        } else {
            fs::remove_file(&p).map_err(|e| format!("清理旧存档文件失败: {}", e))?;
        }
    }
    Ok(())
}

fn device_hostname() -> String {
    Command::new("scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mac".to_string())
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

async fn fetch_save_manifest(client: &WebDavClient, remote_inst: &str) -> Result<SaveManifest, String> {
    let key = format!("{}/saves/index.json", remote_inst);
    match client.get_bytes(&key).await? {
        Some(bytes) => serde_json::from_slice::<SaveManifest>(&bytes)
            .map_err(|e| format!("解析云端存档索引失败: {}", e)),
        None => Ok(SaveManifest::default()),
    }
}

async fn save_remote_manifest(
    client: &WebDavClient,
    remote_inst: &str,
    manifest: &SaveManifest,
) -> Result<(), String> {
    let key = format!("{}/saves/index.json", remote_inst);
    let data = serde_json::to_vec_pretty(manifest)
        .map_err(|e| format!("序列化存档索引失败: {}", e))?;
    client
        .put_bytes(&key, data, "application/json; charset=utf-8")
        .await
}

fn quick_dir_stats(dir: &Path) -> (usize, u64) {
    let Ok(files) = collect_dir_files_sorted(dir) else {
        return (0, 0);
    };
    let latest = files.iter().map(|f| f.3).max().unwrap_or(0);
    (files.len(), latest)
}

#[command]
pub fn detect_save_directories(
    executable_path: String,
    bottle_path: String,
) -> Result<Vec<DetectedSaveCandidate>, String> {
    let mut candidates: Vec<DetectedSaveCandidate> = Vec::new();
    let exe = expand_tilde(executable_path.trim());
    let exe_stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 1) 扫描游戏目录内常见存档子目录
    if let Some(game_dir) = exe.parent() {
        if game_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(game_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let lower = name.to_ascii_lowercase();
                    if GAME_DIR_SAVE_NAMES.iter().any(|k| lower == *k || lower.contains("save")) {
                        let (count, mtime) = quick_dir_stats(&p);
                        if count > 0 {
                            candidates.push(DetectedSaveCandidate {
                                template: format!("{{GAME_DIR}}/{}", name),
                                resolved_path: p.to_string_lossy().into_owned(),
                                file_count: count,
                                modified_at: mtime,
                                source: "游戏目录".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    // 2) 扫描 CrossOver 容器内 Documents / Saved Games / AppData
    let bottle = expand_tilde(bottle_path.trim());
    let cx_user = bottle.join("drive_c/users/crossover");
    let bottle_roots = [
        (cx_user.join("Documents"), "{BOTTLE_DOCS}", "容器 Documents"),
        (
            cx_user.join("Saved Games"),
            "{BOTTLE_SAVED_GAMES}",
            "容器 Saved Games",
        ),
        (
            cx_user.join("AppData/Roaming"),
            "{BOTTLE_APPDATA}",
            "容器 AppData",
        ),
        (
            cx_user.join("AppData/Local"),
            "{BOTTLE_LOCALAPPDATA}",
            "容器 LocalAppData",
        ),
    ];

    for (root, var_prefix, source_label) in bottle_roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(level1) = fs::read_dir(&root) else {
            continue;
        };
        for e1 in level1.flatten() {
            let p1 = e1.path();
            if !p1.is_dir() {
                continue;
            }
            let n1 = e1.file_name().to_string_lossy().into_owned();
            if n1.starts_with('.') || BOTTLE_IGNORE_DIRS.contains(&n1.to_ascii_lowercase().as_str()) {
                continue;
            }
            // 检查二级厂商/作品目录（如 Documents/SAGA PLANETS/金色ラブリッチェ）
            let mut has_child_dir = false;
            if let Ok(level2) = fs::read_dir(&p1) {
                for e2 in level2.flatten() {
                    let p2 = e2.path();
                    if !p2.is_dir() {
                        continue;
                    }
                    has_child_dir = true;
                    let n2 = e2.file_name().to_string_lossy().into_owned();
                    let (count, mtime) = quick_dir_stats(&p2);
                    if count > 0 {
                        candidates.push(DetectedSaveCandidate {
                            template: format!("{}/{}/{}", var_prefix, n1, n2),
                            resolved_path: p2.to_string_lossy().into_owned(),
                            file_count: count,
                            modified_at: mtime,
                            source: source_label.to_string(),
                        });
                    }
                }
            }
            if !has_child_dir {
                let (count, mtime) = quick_dir_stats(&p1);
                if count > 0 {
                    candidates.push(DetectedSaveCandidate {
                        template: format!("{}/{}", var_prefix, n1),
                        resolved_path: p1.to_string_lossy().into_owned(),
                        file_count: count,
                        modified_at: mtime,
                        source: source_label.to_string(),
                    });
                }
            }
        }
    }

    // 排序：游戏目录优先，其次名称匹配 exe stem，其次按最近修改时间倒序
    candidates.sort_by(|a, b| {
        let a_game = a.source == "游戏目录";
        let b_game = b.source == "游戏目录";
        let a_match = !exe_stem.is_empty() && a.template.to_ascii_lowercase().contains(&exe_stem);
        let b_match = !exe_stem.is_empty() && b.template.to_ascii_lowercase().contains(&exe_stem);
        b_game
            .cmp(&a_game)
            .then_with(|| b_match.cmp(&a_match))
            .then_with(|| b.modified_at.cmp(&a.modified_at))
    });
    candidates.truncate(15);
    Ok(candidates)
}

#[command]
pub async fn check_instance_save_sync(
    app: AppHandle,
    instance_id: String,
    instance_name: String,
    save_path_template: String,
    executable_path: String,
    bottle_path: String,
) -> Result<SaveSyncStatus, String> {
    if save_path_template.trim().is_empty() {
        return Ok(SaveSyncStatus {
            status: "unset".to_string(),
            resolved_path: String::new(),
            local_sha256: String::new(),
            local_files: 0,
            local_modified: 0,
            manifest: SaveManifest::default(),
        });
    }
    let save_dir = resolve_save_dir(&save_path_template, &executable_path, &bottle_path)?;
    let fp = compute_dir_fingerprint(&save_dir)?;

    let Some((client, cfg)) = WebDavClient::from_app(&app)? else {
        return Ok(SaveSyncStatus {
            status: "webdav_disabled".to_string(),
            resolved_path: save_dir.to_string_lossy().into_owned(),
            local_sha256: fp.sha256,
            local_files: fp.file_count,
            local_modified: fp.latest_mtime,
            manifest: SaveManifest::default(),
        });
    };
    if !cfg.save_sync_enabled {
        return Ok(SaveSyncStatus {
            status: "webdav_disabled".to_string(),
            resolved_path: save_dir.to_string_lossy().into_owned(),
            local_sha256: fp.sha256,
            local_files: fp.file_count,
            local_modified: fp.latest_mtime,
            manifest: SaveManifest::default(),
        });
    }

    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &instance_name)
        .await;
    let manifest = fetch_save_manifest(&client, &remote_inst).await?;

    let status = if manifest.backups.is_empty() {
        if fp.file_count == 0 {
            "local_empty"
        } else {
            "no_cloud"
        }
    } else if fp.file_count == 0 {
        "cloud_newer"
    } else if !manifest.latest_sha256.is_empty() && manifest.latest_sha256 == fp.sha256 {
        "in_sync"
    } else if manifest.updated_at > fp.latest_mtime.saturating_add(5) {
        "cloud_newer"
    } else {
        "local_newer"
    };

    Ok(SaveSyncStatus {
        status: status.to_string(),
        resolved_path: save_dir.to_string_lossy().into_owned(),
        local_sha256: fp.sha256,
        local_files: fp.file_count,
        local_modified: fp.latest_mtime,
        manifest,
    })
}

#[command]
pub async fn backup_instance_save(
    app: AppHandle,
    instance_id: String,
    instance_name: String,
    save_path_template: String,
    executable_path: String,
    bottle_path: String,
    play_time_sec: u64,
    note: String,
    skip_if_unchanged: bool,
) -> Result<SaveBackupOutcome, String> {
    let Some((client, cfg)) = WebDavClient::from_app(&app)? else {
        return Err("请先在「设置 → 云端与媒体」中启用并配置 WebDAV".into());
    };
    let save_dir = resolve_save_dir(&save_path_template, &executable_path, &bottle_path)?;
    if !save_dir.is_dir() {
        return Err(format!("本地存档目录不存在: {}", save_dir.display()));
    }
    let fp = compute_dir_fingerprint(&save_dir)?;
    if fp.file_count == 0 {
        return Ok(SaveBackupOutcome {
            skipped: true,
            message: "存档目录为空，已跳过备份".into(),
            record: None,
        });
    }

    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &instance_name)
        .await;
    let mut manifest = fetch_save_manifest(&client, &remote_inst).await?;

    if skip_if_unchanged && !manifest.latest_sha256.is_empty() && manifest.latest_sha256 == fp.sha256
    {
        return Ok(SaveBackupOutcome {
            skipped: true,
            message: "存档内容未发生变化，无需重复上传".into(),
            record: None,
        });
    }

    let ts = timestamp_tag();
    let file_name = format!("save_{}.zip", ts);
    let tmp_zip = app
        .path()
        .resolve(
            format!("save_staging/{}_{}", webdav::short_instance_id(&instance_id), file_name),
            BaseDirectory::AppCache,
        )
        .unwrap_or_else(|_| std::env::temp_dir().join(&file_name));

    let zip_size = create_zip_from_dir(&save_dir, &tmp_zip)?;
    let remote_zip = format!("{}/saves/{}", remote_inst, file_name);
    let upload_res = client
        .put_file(&remote_zip, &tmp_zip, "application/zip")
        .await;
    let _ = fs::remove_file(&tmp_zip);
    upload_res?;

    let now = now_unix_secs();
    let record = SaveBackupRecord {
        id: format!("{}_{}", now, webdav::short_instance_id(&fp.sha256)),
        file_name: file_name.clone(),
        created_at: now,
        size_bytes: zip_size,
        file_count: fp.file_count,
        sha256: fp.sha256.clone(),
        device_name: device_hostname(),
        play_time_sec,
        note: note.trim().to_string(),
    };

    manifest.updated_at = now;
    manifest.latest_sha256 = fp.sha256;
    manifest.backups.insert(0, record.clone());

    let max_keep = cfg.save_max_backups.max(1);
    while manifest.backups.len() > max_keep {
        if let Some(old) = manifest.backups.pop() {
            let old_key = format!("{}/saves/{}", remote_inst, old.file_name);
            let _ = client.delete(&old_key).await;
        }
    }

    save_remote_manifest(&client, &remote_inst, &manifest).await?;

    Ok(SaveBackupOutcome {
        skipped: false,
        message: format!("已上传存档快照 {}", file_name),
        record: Some(record),
    })
}

#[command]
pub async fn restore_instance_save(
    app: AppHandle,
    instance_id: String,
    instance_name: String,
    save_path_template: String,
    executable_path: String,
    bottle_path: String,
    backup_file_name: String,
) -> Result<(), String> {
    if backup_file_name.is_empty()
        || backup_file_name.contains('/')
        || backup_file_name.contains('\\')
    {
        return Err("无效的备份文件名".into());
    }
    let Some((client, _)) = WebDavClient::from_app(&app)? else {
        return Err("请先在「设置 → 云端与媒体」中启用并配置 WebDAV".into());
    };
    let save_dir = resolve_save_dir(&save_path_template, &executable_path, &bottle_path)?;
    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &instance_name)
        .await;
    let remote_zip = format!("{}/saves/{}", remote_inst, backup_file_name);

    let cache_dir = app
        .path()
        .resolve("save_rollback", BaseDirectory::AppCache)
        .unwrap_or_else(|_| std::env::temp_dir().join("asumigal_save_rollback"));
    let _ = fs::create_dir_all(&cache_dir);

    let downloaded_zip = cache_dir.join(format!("dl_{}", backup_file_name));
    let ok = client.download_to_file(&remote_zip, &downloaded_zip).await?;
    if !ok {
        return Err(format!("云端不存在该存档备份: {}", backup_file_name));
    }

    // 先校验下载的压缩包完整性
    {
        let f = File::open(&downloaded_zip).map_err(|e| format!("打开下载压缩包失败: {}", e))?;
        ZipArchive::new(f).map_err(|e| format!("云端压缩包校验失败: {}", e))?;
    }

    // 覆盖本地前先做安全回滚快照（借鉴 ReinaManager 原子回滚思路）
    let rollback_zip = cache_dir.join(format!(
        "{}_pre_restore_rollback.zip",
        webdav::short_instance_id(&instance_id)
    ));
    let has_rollback = if save_dir.is_dir() && compute_dir_fingerprint(&save_dir)?.file_count > 0 {
        create_zip_from_dir(&save_dir, &rollback_zip)?;
        true
    } else {
        false
    };

    let restore_res = (|| -> Result<(), String> {
        fs::create_dir_all(&save_dir).map_err(|e| format!("创建本地存档目录失败: {}", e))?;
        clear_dir_contents(&save_dir)?;
        extract_zip_to_dir(&downloaded_zip, &save_dir)?;
        Ok(())
    })();

    let _ = fs::remove_file(&downloaded_zip);

    if let Err(err) = restore_res {
        if has_rollback {
            let _ = clear_dir_contents(&save_dir);
            let _ = extract_zip_to_dir(&rollback_zip, &save_dir);
        }
        return Err(format!("恢复存档失败（已自动回滚至恢复前状态）: {}", err));
    }

    Ok(())
}

#[command]
pub async fn delete_instance_save_backup(
    app: AppHandle,
    instance_id: String,
    instance_name: String,
    backup_file_name: String,
) -> Result<(), String> {
    if backup_file_name.is_empty()
        || backup_file_name.contains('/')
        || backup_file_name.contains('\\')
    {
        return Err("无效的备份文件名".into());
    }
    let Some((client, _)) = WebDavClient::from_app(&app)? else {
        return Err("未启用 WebDAV 云端同步".into());
    };
    let remote_inst = client
        .resolve_instance_remote_dir(&instance_id, &instance_name)
        .await;
    let remote_zip = format!("{}/saves/{}", remote_inst, backup_file_name);
    client.delete(&remote_zip).await?;

    let mut manifest = fetch_save_manifest(&client, &remote_inst).await?;
    manifest
        .backups
        .retain(|b| b.file_name != backup_file_name);
    manifest.latest_sha256 = manifest
        .backups
        .first()
        .map(|b| b.sha256.clone())
        .unwrap_or_default();
    manifest.updated_at = manifest
        .backups
        .first()
        .map(|b| b.created_at)
        .unwrap_or(0);
    save_remote_manifest(&client, &remote_inst, &manifest).await?;
    Ok(())
}

#[command]
pub fn open_save_directory(
    save_path_template: String,
    executable_path: String,
    bottle_path: String,
) -> Result<(), String> {
    let dir = resolve_save_dir(&save_path_template, &executable_path, &bottle_path)?;
    if !dir.exists() {
        return Err(format!("目录尚不存在: {}", dir.display()));
    }
    Command::new("open")
        .arg(&dir)
        .status()
        .map_err(|e| format!("打开存档目录失败: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_save_dir_templates() {
        let p1 = resolve_save_dir(
            "{GAME_DIR}/savedata",
            "/Volumes/Jayi-1TSSD/games/金辉恋曲四重奏/SiglusEngineCHS.exe",
            "/Users/test/Bottles/WinGal",
        )
        .unwrap();
        assert_eq!(
            p1,
            PathBuf::from("/Volumes/Jayi-1TSSD/games/金辉恋曲四重奏/savedata")
        );

        let p2 = resolve_save_dir(
            "{BOTTLE_DOCS}/SAGA PLANETS/Kiniro",
            "/Volumes/Jayi-1TSSD/games/金辉恋曲四重奏/SiglusEngineCHS.exe",
            "/Users/test/Bottles/WinGal",
        )
        .unwrap();
        assert_eq!(
            p2,
            PathBuf::from("/Users/test/Bottles/WinGal/drive_c/users/crossover/Documents/SAGA PLANETS/Kiniro")
        );
    }

    #[test]
    fn test_save_fingerprint_and_zip_roundtrip() {
        let base = std::env::temp_dir().join(format!("asumigal_save_test_{}", now_unix_secs()));
        let src = base.join("src");
        let dst = base.join("dst");
        let zip_file = base.join("backup.zip");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("global.sav"), b"hello-galgame-save").unwrap();
        fs::write(src.join("sub/slot01.dat"), b"slot-data-12345").unwrap();
        fs::write(src.join(".DS_Store"), b"ignore-me").unwrap();

        let fp1 = compute_dir_fingerprint(&src).unwrap();
        assert_eq!(fp1.file_count, 2);
        assert!(!fp1.sha256.is_empty());

        let zip_sz = create_zip_from_dir(&src, &zip_file).unwrap();
        assert!(zip_sz > 0);

        extract_zip_to_dir(&zip_file, &dst).unwrap();
        let fp2 = compute_dir_fingerprint(&dst).unwrap();
        assert_eq!(fp1.sha256, fp2.sha256);
        assert_eq!(fp2.file_count, 2);

        let _ = fs::remove_dir_all(&base);
    }
}
