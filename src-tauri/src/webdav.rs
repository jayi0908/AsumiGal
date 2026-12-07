use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::{Client, Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::path::BaseDirectory;
use tauri::{command, AppHandle, Manager};

const WEBDAV_CONFIG_FILENAME: &str = "webdav_config.json";
const KEYCHAIN_SERVICE: &str = "com.jayi0908.asumigal.webdav";

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:resourcetype/>
    <d:getcontentlength/>
    <d:getlastmodified/>
  </d:prop>
</d:propfind>"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebDavConfig {
    pub enabled: bool,
    pub server_url: String,
    pub base_dir: String,
    pub username: String,
    /// 绕过系统代理直连（123云盘、坚果云、Alist、局域网 NAS 推荐开启）
    pub bypass_proxy: bool,
    pub screenshot_cloud_enabled: bool,
    /// "keep_cache_mb" | "release_after_upload" | "keep_all"
    pub screenshot_retention: String,
    pub screenshot_cache_mb: u64,
    pub save_sync_enabled: bool,
    pub save_auto_backup_on_exit: bool,
    pub save_pre_launch_check: bool,
    pub save_max_backups: usize,
    pub voice_cloud_enabled: bool,
    /// "spectral_fast" | "ai_uvr" | "direct_lossless"
    pub voice_separation_mode: String,
    /// "flac" | "m4a"
    pub voice_format: String,
    pub voice_replay_seconds: u32,
    /// 是否在游戏运行期间常驻开启系统音频回溯缓冲（默认关闭，避免平时触发 macOS 菜单栏共享提示）
    pub voice_replay_buffer_enabled: bool,
}

impl Default for WebDavConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: String::new(),
            base_dir: "/AsumiGal".to_string(),
            username: String::new(),
            bypass_proxy: true,
            screenshot_cloud_enabled: true,
            screenshot_retention: "keep_cache_mb".to_string(),
            screenshot_cache_mb: 500,
            save_sync_enabled: true,
            save_auto_backup_on_exit: true,
            save_pre_launch_check: true,
            save_max_backups: 10,
            voice_cloud_enabled: true,
            voice_separation_mode: "spectral_fast".to_string(),
            voice_format: "flac".to_string(),
            voice_replay_seconds: 15,
            voice_replay_buffer_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavConfigResponse {
    pub config: WebDavConfig,
    pub has_password: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DavItem {
    pub href: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub last_modified: Option<String>,
}

fn config_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .resolve(WEBDAV_CONFIG_FILENAME, BaseDirectory::AppLocalData)
        .map_err(|e| format!("无法解析 WebDAV 配置文件路径: {}", e))
}

pub fn load_webdav_config(app: &AppHandle) -> WebDavConfig {
    let Ok(path) = config_file_path(app) else {
        return WebDavConfig::default();
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return WebDavConfig::default();
    };
    serde_json::from_str::<WebDavConfig>(&text).unwrap_or_default()
}

pub fn persist_webdav_config(app: &AppHandle, cfg: &WebDavConfig) -> Result<(), String> {
    let path = config_file_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {}", e))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {}", e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &json).map_err(|e| format!("写入临时配置失败: {}", e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("保存 WebDAV 配置失败: {}", e))?;
    Ok(())
}

fn keychain_account_key(username: &str) -> String {
    let u = username.trim();
    if u.is_empty() {
        "default".to_string()
    } else {
        u.to_string()
    }
}

pub fn save_keychain_password(username: &str, password: &str) -> Result<(), String> {
    let account = keychain_account_key(username);
    let output = Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-U",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            &account,
            "-w",
            password,
        ])
        .output()
        .map_err(|e| format!("调用 macOS 钥匙串失败: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(format!("写入系统钥匙串失败: {}", stderr))
    }
}

pub fn load_keychain_password(username: &str) -> Option<String> {
    let account = keychain_account_key(username);
    let output = Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            &account,
            "-w",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let pw = String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(&['\r', '\n'][..])
        .to_string();
    if pw.is_empty() {
        None
    } else {
        Some(pw)
    }
}

pub fn normalize_rel_path(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .collect::<Vec<_>>()
        .join("/")
}

pub fn short_instance_id(instance_id: &str) -> String {
    let filtered: String = instance_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if filtered.is_empty() {
        "instance".to_string()
    } else {
        filtered.to_ascii_lowercase()
    }
}

pub fn sanitize_folder_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let cleaned = out.trim().trim_matches('.').trim().to_string();
    if cleaned.is_empty() {
        "Game".to_string()
    } else {
        cleaned.chars().take(48).collect()
    }
}

pub fn preferred_instance_folder(instance_id: &str, instance_name: &str) -> String {
    format!(
        "instances/{}__{}",
        sanitize_folder_name(instance_name),
        short_instance_id(instance_id)
    )
}

#[derive(Clone)]
pub struct WebDavClient {
    http: Client,
    server_url: String,
    base_dir: String,
    username: String,
    password: String,
    verified_dirs: Arc<Mutex<HashSet<String>>>,
}

impl WebDavClient {
    pub fn new(
        server_url: &str,
        base_dir: &str,
        username: &str,
        password: &str,
        bypass_proxy: bool,
    ) -> Result<Self, String> {
        let clean_url = server_url.trim().trim_end_matches('/').to_string();
        if clean_url.is_empty()
            || (!clean_url.starts_with("http://") && !clean_url.starts_with("https://"))
        {
            return Err("WebDAV 服务器地址必须以 http:// 或 https:// 开头".into());
        }
        let mut builder = Client::builder()
            // 强制 HTTP/1.1，避免国内网盘网关（如 123 云盘）或代理隧道在 HTTP/2 下对 MKCOL/PUT 触发连接重置
            .http1_only()
            .pool_max_idle_per_host(1)
            .pool_idle_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(15))
            .user_agent("AsumiGal-WebDAV/0.6")
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(120));
        if bypass_proxy {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| format!("创建 WebDAV HTTP 客户端失败: {}", e))?;

        Ok(Self {
            http,
            server_url: clean_url,
            base_dir: normalize_rel_path(base_dir),
            username: username.trim().to_string(),
            password: password.to_string(),
            verified_dirs: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    pub fn from_app(app: &AppHandle) -> Result<Option<(Self, WebDavConfig)>, String> {
        let cfg = load_webdav_config(app);
        if !cfg.enabled || cfg.server_url.trim().is_empty() {
            return Ok(None);
        }
        let pw = load_keychain_password(&cfg.username).unwrap_or_default();
        let client = Self::new(
            &cfg.server_url,
            &cfg.base_dir,
            &cfg.username,
            &pw,
            cfg.bypass_proxy,
        )?;
        Ok(Some((client, cfg)))
    }

    pub fn build_url(&self, rel_key: &str, is_collection: bool) -> String {
        let mut url = self.server_url.clone();
        let combined = match (self.base_dir.is_empty(), normalize_rel_path(rel_key)) {
            (true, rel) => rel,
            (false, rel) if rel.is_empty() => self.base_dir.clone(),
            (false, rel) => format!("{}/{}", self.base_dir, rel),
        };
        if !combined.is_empty() {
            for seg in combined.split('/') {
                if !seg.is_empty() {
                    url.push('/');
                    url.push_str(&urlencoding::encode(seg));
                }
            }
        }
        if is_collection && !url.ends_with('/') {
            url.push('/');
        }
        url
    }

    fn build_server_rel_url(&self, full_rel: &str, is_collection: bool) -> String {
        let mut url = self.server_url.clone();
        for seg in normalize_rel_path(full_rel).split('/') {
            if !seg.is_empty() {
                url.push('/');
                url.push_str(&urlencoding::encode(seg));
            }
        }
        if is_collection && !url.ends_with('/') {
            url.push('/');
        }
        url
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.username.is_empty() && self.password.is_empty() {
            req
        } else {
            req.basic_auth(&self.username, Some(&self.password))
        }
    }

    async fn send_with_retry<F>(&self, label: &str, mut make_req: F) -> Result<Response, String>
    where
        F: FnMut() -> reqwest::RequestBuilder,
    {
        let max_attempts = 3u32;
        for attempt in 1..=max_attempts {
            match self.apply_auth(make_req()).send().await {
                Ok(resp) => {
                    let st = resp.status();
                    if (st == StatusCode::TOO_MANY_REQUESTS
                        || st == StatusCode::BAD_GATEWAY
                        || st == StatusCode::SERVICE_UNAVAILABLE
                        || st == StatusCode::GATEWAY_TIMEOUT)
                        && attempt < max_attempts
                    {
                        let _ = resp.bytes().await;
                        tokio::time::sleep(Duration::from_millis(500 * attempt as u64)).await;
                        continue;
                    }
                    return Ok(resp);
                }
                Err(e) => {
                    if attempt < max_attempts {
                        tokio::time::sleep(Duration::from_millis(250 * attempt as u64)).await;
                        continue;
                    }
                    return Err(format!("{} 失败: {}", label, e));
                }
            }
        }
        Err(format!("{} 失败: 超过最大重试次数", label))
    }

    async fn dir_exists_remote(&self, full_rel: &str) -> Result<bool, String> {
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let url = self.build_server_rel_url(full_rel, true);
        let resp = self
            .send_with_retry(&format!("检查目录 {}", full_rel), || {
                self.http
                    .request(method.clone(), &url)
                    .header("Depth", "0")
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(PROPFIND_BODY)
            })
            .await?;
        let st = resp.status();
        let _ = resp.bytes().await;
        if st.is_success() || st == StatusCode::MULTI_STATUS {
            return Ok(true);
        }
        if st == StatusCode::UNAUTHORIZED || st == StatusCode::FORBIDDEN {
            return Err(format!("WebDAV 认证或权限失败 ({})，无法访问目录 {}", st, full_rel));
        }
        Ok(false)
    }

    pub async fn test_root_access(&self) -> Result<(), String> {
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let root_url = format!("{}/", self.server_url);
        let resp = self
            .send_with_retry("连接 WebDAV 根目录", || {
                self.http
                    .request(method.clone(), &root_url)
                    .header("Depth", "0")
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(PROPFIND_BODY)
            })
            .await?;

        let status = resp.status();
        let _ = resp.bytes().await;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(format!("WebDAV 认证失败 ({})，请检查用户名与密码/应用专用密码", status));
        }
        if !status.is_success() && status != StatusCode::MULTI_STATUS {
            return Err(format!("WebDAV 响应异常: HTTP {}", status));
        }
        self.ensure_dir_all("").await?;
        Ok(())
    }

    pub async fn ensure_dir_all(&self, rel_dir: &str) -> Result<(), String> {
        let full = match (self.base_dir.is_empty(), normalize_rel_path(rel_dir)) {
            (true, rel) => rel,
            (false, rel) if rel.is_empty() => self.base_dir.clone(),
            (false, rel) => format!("{}/{}", self.base_dir, rel),
        };
        if full.is_empty() {
            return Ok(());
        }
        if self
            .verified_dirs
            .lock()
            .ok()
            .map(|s| s.contains(&full))
            .unwrap_or(false)
        {
            return Ok(());
        }

        let mkcol = Method::from_bytes(b"MKCOL").unwrap();
        let mut accum = String::new();
        for seg in full.split('/') {
            if seg.is_empty() {
                continue;
            }
            if !accum.is_empty() {
                accum.push('/');
            }
            accum.push_str(seg);

            if self
                .verified_dirs
                .lock()
                .ok()
                .map(|s| s.contains(&accum))
                .unwrap_or(false)
            {
                continue;
            }

            // 1) 先用 PROPFIND Depth:0 检查目录是否已存在，避免向 123 云盘等网盘发送多余 MKCOL
            if self.dir_exists_remote(&accum).await? {
                if let Ok(mut set) = self.verified_dirs.lock() {
                    set.insert(accum.clone());
                }
                continue;
            }

            // 2) 不存在时再发送带显式 Content-Length: 0 的 MKCOL（先试带尾部斜杠，再试无尾部斜杠兼容不同网关）
            let url_slash = self.build_server_rel_url(&accum, true);
            let resp = self
                .send_with_retry(&format!("MKCOL {}", accum), || {
                    self.http
                        .request(mkcol.clone(), &url_slash)
                        .header("Content-Length", "0")
                        .body(Vec::<u8>::new())
                })
                .await?;
            let st = resp.status();
            let _ = resp.bytes().await;

            if st.is_success()
                || st == StatusCode::METHOD_NOT_ALLOWED
                || st == StatusCode::MOVED_PERMANENTLY
                || st == StatusCode::FOUND
            {
                if let Ok(mut set) = self.verified_dirs.lock() {
                    set.insert(accum.clone());
                }
                continue;
            }

            // 部分网关要求 MKCOL 不带尾部斜杠
            let url_no_slash = self.build_server_rel_url(&accum, false);
            let resp2 = self
                .send_with_retry(&format!("MKCOL {}", accum), || {
                    self.http
                        .request(mkcol.clone(), &url_no_slash)
                        .header("Content-Length", "0")
                        .body(Vec::<u8>::new())
                })
                .await?;
            let st2 = resp2.status();
            let _ = resp2.bytes().await;

            if st2.is_success()
                || st2 == StatusCode::METHOD_NOT_ALLOWED
                || self.dir_exists_remote(&accum).await.unwrap_or(false)
            {
                if let Ok(mut set) = self.verified_dirs.lock() {
                    set.insert(accum.clone());
                }
                continue;
            }

            if st2 == StatusCode::UNAUTHORIZED || st2 == StatusCode::FORBIDDEN {
                return Err(format!("WebDAV 权限不足 ({})，无法创建目录 {}", st2, accum));
            }
            return Err(format!("创建远端目录 {} 失败: HTTP {}", accum, st2));
        }
        Ok(())
    }

    pub async fn propfind(&self, rel_key: &str, depth: &str) -> Result<Vec<DavItem>, String> {
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let url = self.build_url(rel_key, true);
        let depth_str = depth.to_string();
        let resp = self
            .send_with_retry("WebDAV PROPFIND", || {
                self.http
                    .request(method.clone(), &url)
                    .header("Depth", &depth_str)
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(PROPFIND_BODY)
            })
            .await?;

        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            let _ = resp.bytes().await;
            return Ok(Vec::new());
        }
        if !status.is_success() && status != StatusCode::MULTI_STATUS {
            let _ = resp.bytes().await;
            return Err(format!("WebDAV PROPFIND 异常: HTTP {}", status));
        }
        let xml = resp
            .text()
            .await
            .map_err(|e| format!("读取 WebDAV 响应失败: {}", e))?;
        parse_propfind_xml(&xml, &url)
    }

    pub async fn put_bytes(
        &self,
        rel_key: &str,
        data: Vec<u8>,
        content_type: &str,
    ) -> Result<(), String> {
        // 先确保父目录已就绪（带内存缓存，同目录后续文件 0 额外请求），避免向不存在路径发大文件 PUT 导致网关重置连接
        if let Some((parent, _)) = normalize_rel_path(rel_key).rsplit_once('/') {
            self.ensure_dir_all(parent).await?;
        } else {
            self.ensure_dir_all("").await?;
        }

        let url = self.build_url(rel_key, false);
        let len_str = data.len().to_string();
        let ctype = content_type.to_string();
        let resp = self
            .send_with_retry("WebDAV 上传", || {
                self.http
                    .put(&url)
                    .header("Content-Type", &ctype)
                    .header("Content-Length", &len_str)
                    .body(data.clone())
            })
            .await?;

        let status = resp.status();
        let _ = resp.bytes().await;
        if status.is_success() {
            return Ok(());
        }
        Err(format!("WebDAV 上传失败: HTTP {}", status))
    }

    pub async fn put_file(
        &self,
        rel_key: &str,
        local_path: &Path,
        content_type: &str,
    ) -> Result<(), String> {
        let bytes = fs::read(local_path)
            .map_err(|e| format!("读取本地文件失败 ({}): {}", local_path.display(), e))?;
        self.put_bytes(rel_key, bytes, content_type).await
    }

    pub async fn get_bytes(&self, rel_key: &str) -> Result<Option<Vec<u8>>, String> {
        let url = self.build_url(rel_key, false);
        let resp = self
            .send_with_retry("WebDAV 下载", || self.http.get(&url))
            .await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            let _ = resp.bytes().await;
            return Ok(None);
        }
        if !status.is_success() {
            let _ = resp.bytes().await;
            return Err(format!("WebDAV 下载失败: HTTP {}", status));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取 WebDAV 数据失败: {}", e))?;
        Ok(Some(bytes.to_vec()))
    }

    pub async fn download_to_file(
        &self,
        rel_key: &str,
        local_dest: &Path,
    ) -> Result<bool, String> {
        let Some(bytes) = self.get_bytes(rel_key).await? else {
            return Ok(false);
        };
        if let Some(parent) = local_dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建本地缓存目录失败: {}", e))?;
        }
        let tmp = local_dest.with_extension("dl.tmp");
        fs::write(&tmp, &bytes).map_err(|e| format!("写入下载缓存失败: {}", e))?;
        fs::rename(&tmp, local_dest).map_err(|e| format!("落盘缓存文件失败: {}", e))?;
        Ok(true)
    }

    pub async fn delete(&self, rel_key: &str) -> Result<(), String> {
        let url = self.build_url(rel_key, false);
        let resp = self
            .send_with_retry("WebDAV 删除", || self.http.delete(&url))
            .await?;
        let status = resp.status();
        let _ = resp.bytes().await;
        if status.is_success() || status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(format!("WebDAV 删除失败: HTTP {}", status))
        }
    }

    /// 解析实例在 WebDAV 上的远端目录：
    /// 若远端 instances/ 下已存在以 __<short_id> 结尾的目录则复用（重命名实例也不丢云端数据）
    pub async fn resolve_instance_remote_dir(
        &self,
        instance_id: &str,
        instance_name: &str,
    ) -> String {
        let suffix = format!("__{}", short_instance_id(instance_id));
        if let Ok(items) = self.propfind("instances", "1").await {
            for item in items {
                if item.is_dir && item.name.to_ascii_lowercase().ends_with(&suffix) {
                    return format!("instances/{}", item.name);
                }
            }
        }
        preferred_instance_folder(instance_id, instance_name)
    }
}

fn extract_path_from_url_or_href(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(idx) = trimmed.find("://") {
        let rest = &trimmed[idx + 3..];
        if let Some(slash) = rest.find('/') {
            return rest[slash..].trim_end_matches('/').to_string();
        }
        return String::new();
    }
    trimmed.trim_end_matches('/').to_string()
}

pub fn parse_propfind_xml(xml: &str, request_url: &str) -> Result<Vec<DavItem>, String> {
    let mut reader = Reader::from_str(xml);
    reader.trim_text(true);
    let mut buf = Vec::new();

    let req_path = urlencoding::decode(&extract_path_from_url_or_href(request_url))
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| extract_path_from_url_or_href(request_url));

    let mut items = Vec::new();
    let mut in_response = false;
    let mut current_tag = String::new();

    let mut cur_href = String::new();
    let mut cur_is_dir = false;
    let mut cur_size: u64 = 0;
    let mut cur_modified: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "response" {
                    in_response = true;
                    cur_href.clear();
                    cur_is_dir = false;
                    cur_size = 0;
                    cur_modified = None;
                } else if in_response {
                    if name == "collection" {
                        cur_is_dir = true;
                    }
                    current_tag = name;
                }
            }
            Ok(Event::Empty(e)) => {
                if in_response {
                    let name =
                        String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                    if name == "collection" {
                        cur_is_dir = true;
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_response {
                    let text = e.unescape().unwrap_or_default().trim().to_string();
                    match current_tag.as_str() {
                        "href" => cur_href.push_str(&text),
                        "getcontentlength" => {
                            if let Ok(n) = text.parse::<u64>() {
                                cur_size = n;
                            }
                        }
                        "getlastmodified" => {
                            if !text.is_empty() {
                                cur_modified = Some(text);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "response" && in_response {
                    in_response = false;
                    let raw_path = extract_path_from_url_or_href(&cur_href);
                    let decoded_path = urlencoding::decode(&raw_path)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| raw_path.clone());
                    // 跳过被查询目录自身
                    if decoded_path != req_path {
                        let item_name = decoded_path
                            .rsplit('/')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if !item_name.is_empty() {
                            items.push(DavItem {
                                href: cur_href.clone(),
                                name: item_name,
                                is_dir: cur_is_dir,
                                size: cur_size,
                                last_modified: cur_modified.clone(),
                            });
                        }
                    }
                }
                if name == current_tag {
                    current_tag.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("解析 WebDAV XML 响应失败: {}", e)),
            _ => {}
        }
        buf.clear();
    }
    Ok(items)
}

#[command]
pub fn get_webdav_config(app: AppHandle) -> Result<WebDavConfigResponse, String> {
    let config = load_webdav_config(&app);
    let has_password = load_keychain_password(&config.username).is_some();
    Ok(WebDavConfigResponse {
        config,
        has_password,
    })
}

#[command]
pub fn save_webdav_config(
    app: AppHandle,
    mut config: WebDavConfig,
    password: Option<String>,
) -> Result<(), String> {
    config.server_url = config.server_url.trim().trim_end_matches('/').to_string();
    config.base_dir = format!("/{}", normalize_rel_path(&config.base_dir));
    if config.base_dir == "/" {
        config.base_dir = "/AsumiGal".to_string();
    }
    config.username = config.username.trim().to_string();
    config.save_max_backups = config.save_max_backups.clamp(1, 50);
    config.screenshot_cache_mb = config.screenshot_cache_mb.clamp(50, 20480);
    config.voice_replay_seconds = config.voice_replay_seconds.clamp(5, 30);

    if let Some(pw) = password {
        if !pw.is_empty() {
            save_keychain_password(&config.username, &pw)?;
        }
    }
    persist_webdav_config(&app, &config)
}

#[command]
pub async fn test_webdav_connection(
    app: AppHandle,
    server_url: String,
    base_dir: String,
    username: String,
    password: Option<String>,
    bypass_proxy: Option<bool>,
) -> Result<String, String> {
    let saved_cfg = load_webdav_config(&app);
    let effective_pw = match password {
        Some(p) if !p.is_empty() => p,
        _ => {
            let stored_user = if username.trim().is_empty() {
                saved_cfg.username
            } else {
                username.clone()
            };
            load_keychain_password(&stored_user).unwrap_or_default()
        }
    };
    let bypass = bypass_proxy.unwrap_or(saved_cfg.bypass_proxy);
    let client = WebDavClient::new(&server_url, &base_dir, &username, &effective_pw, bypass)?;
    client.test_root_access().await?;
    Ok(format!("连接成功，云端根目录 {} 已就绪", client.build_url("", true)))
}

#[command]
pub fn mount_webdav_in_finder(app: AppHandle) -> Result<String, String> {
    let cfg = load_webdav_config(&app);
    if cfg.server_url.trim().is_empty() {
        return Err("请先配置并保存 WebDAV 服务器地址".into());
    }
    let pw = load_keychain_password(&cfg.username).unwrap_or_default();
    let client = WebDavClient::new(
        &cfg.server_url,
        &cfg.base_dir,
        &cfg.username,
        &pw,
        cfg.bypass_proxy,
    )?;
    let target_url = client.build_url("", true);

    // 减少访达向网络卷写入 .DS_Store 垃圾文件（尽力执行，失败不阻塞挂载）
    let _ = Command::new("defaults")
        .args([
            "write",
            "com.apple.desktopservices",
            "DSDontWriteNetworkStores",
            "-bool",
            "true",
        ])
        .status();

    let status = Command::new("open")
        .arg(&target_url)
        .status()
        .map_err(|e| format!("唤起访达挂载失败: {}", e))?;
    if !status.success() {
        return Err("唤起访达挂载 WebDAV 失败，请在访达按 ⌘K 手动连接".into());
    }
    Ok(target_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_webdav_url_and_slug() {
        let client = WebDavClient::new(
            "https://dav.example.com/dav/",
            "/AsumiGal/",
            "user",
            "pass",
            true,
        )
        .unwrap();
        assert_eq!(
            client.build_url("instances/金辉恋曲四重奏__a172eb4e/screenshots", true),
            "https://dav.example.com/dav/AsumiGal/instances/%E9%87%91%E8%BE%89%E6%81%8B%E6%9B%B2%E5%9B%9B%E9%87%8D%E5%A5%8F__a172eb4e/screenshots/"
        );
        assert_eq!(
            preferred_instance_folder("a172eb4e-b28e-4dc6-882c-22455fa5511e", "金辉/恋曲:四重奏"),
            "instances/金辉_恋曲_四重奏__a172eb4e"
        );
    }

    #[test]
    fn test_parse_propfind_xml_namespaces() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
          <D:response>
            <D:href>/dav/AsumiGal/instances/</D:href>
            <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
          </D:response>
          <D:response>
            <D:href>/dav/AsumiGal/instances/%E9%87%91%E8%BE%89__a172eb4e/</D:href>
            <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
          </D:response>
          <D:response>
            <D:href>/dav/AsumiGal/instances/Screenshot_20261207_120000.png</D:href>
            <D:propstat><D:prop><D:resourcetype/><D:getcontentlength>4567890</D:getcontentlength></D:prop></D:propstat>
          </D:response>
        </D:multistatus>"#;

        let items = parse_propfind_xml(xml, "https://dav.example.com/dav/AsumiGal/instances/").unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].is_dir);
        assert_eq!(items[0].name, "金辉__a172eb4e");
        assert!(!items[1].is_dir);
        assert_eq!(items[1].name, "Screenshot_20261207_120000.png");
        assert_eq!(items[1].size, 4567890);
    }
}
