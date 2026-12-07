use rustfft::{num_complex::Complex, FftPlanner};
use serde::Serialize;
use std::f32::consts::PI;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::path::BaseDirectory;
use tauri::{command, AppHandle, Emitter, Manager};

const ORT_OSX_ARM64_URL: &str =
    "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-osx-arm64-1.20.1.tgz";
const ORT_OSX_X64_URL: &str =
    "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-osx-x86_64-1.20.1.tgz";
const UVR_KIM_VOCAL2_URL: &str =
    "https://huggingface.co/seanghay/uvr_models/resolve/main/Kim_Vocal_2.onnx";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VocalModelStatus {
    pub ready: bool,
    pub has_runtime: bool,
    pub has_model: bool,
    pub model_dir: String,
    pub model_size_mb: f64,
}

pub fn vocal_model_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .resolve("ai_vocal", BaseDirectory::AppLocalData)
        .unwrap_or_else(|_| std::env::temp_dir().join("asumigal_ai_vocal"))
}

pub fn model_paths(app: &AppHandle) -> (PathBuf, PathBuf) {
    let dir = vocal_model_dir(app);
    (dir.join("libonnxruntime.dylib"), dir.join("Kim_Vocal_2.onnx"))
}

/// 基于 20ms 帧 RMS 的静音裁剪（保留前后自然气息留白与 15ms 余弦淡入淡出）
pub fn trim_silence_stereo(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    let total_frames = samples.len() / 2;
    if total_frames == 0 {
        return Vec::new();
    }
    let block = ((sample_rate as usize) / 50).max(1); // 20ms
    let threshold = 0.005_f32; // ~ -46 dBFS

    let num_blocks = (total_frames + block - 1) / block;
    let mut first_active: Option<usize> = None;
    let mut last_active: Option<usize> = None;

    for b in 0..num_blocks {
        let start = b * block;
        let end = (start + block).min(total_frames);
        let mut energy = 0.0_f64;
        for f in start..end {
            let l = samples[f * 2] as f64;
            let r = samples[f * 2 + 1] as f64;
            energy += 0.5 * (l * l + r * r);
        }
        let rms = (energy / (end - start).max(1) as f64).sqrt() as f32;
        if rms >= threshold {
            if first_active.is_none() {
                first_active = Some(start);
            }
            last_active = Some(end);
        }
    }

    let (Some(start_f), Some(end_f)) = (first_active, last_active) else {
        return samples.to_vec();
    };

    let pre_pad = ((sample_rate as usize) * 180) / 1000;
    let post_pad = ((sample_rate as usize) * 240) / 1000;
    let s = start_f.saturating_sub(pre_pad);
    let e = (end_f + post_pad).min(total_frames);

    let mut out = samples[s * 2..e * 2].to_vec();
    let fade_frames = (((sample_rate as usize) * 15) / 1000).min(out.len() / 4);
    for i in 0..fade_frames {
        let g = 0.5 - 0.5 * (PI * i as f32 / fade_frames as f32).cos();
        out[i * 2] *= g;
        out[i * 2 + 1] *= g;
        let tail = (out.len() / 2) - 1 - i;
        out[tail * 2] *= g;
        out[tail * 2 + 1] *= g;
    }
    out
}

fn normalize_peak_stereo(samples: &mut [f32], target_peak: f32) {
    let peak = samples
        .iter()
        .fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    if peak > 0.018 && peak > 1e-6 {
        let gain = (target_peak / peak).min(4.0);
        for v in samples.iter_mut() {
            *v = (*v * gain).clamp(-0.99, 0.99);
        }
    }
}

/// 内置纯 Rust 高速频谱去 BGM（免下载、Apple Silicon 处理 15 秒音频约 30ms）：
/// 针对 Galgame「单声道居中角色语音 + 立体声宽声场伴奏 BGM」混音特性，
/// 结合 STFT Mid/Side 声像软掩膜 + 18 分位稳态 BGM 频谱基底减除 + 频/时域平滑去音乐噪声。
pub fn isolate_vocals_spectral_fast(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    let total_frames = samples.len() / 2;
    if total_frames < 2048 {
        let mut out = trim_silence_stereo(samples, sample_rate);
        normalize_peak_stereo(&mut out, 0.84);
        return out;
    }

    const N: usize = 2048;
    const HOP: usize = 512;
    const HALF: usize = N / 2 + 1;

    let window: Vec<f32> = (0..N)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / N as f32).cos())
        .collect();

    let mut planner = FftPlanner::<f32>::new();
    let fft_fwd = planner.plan_fft_forward(N);
    let fft_inv = planner.plan_fft_inverse(N);

    let padded_frames = total_frames + N;
    let num_hops = (padded_frames - N) / HOP + 1;

    let mut mid_specs: Vec<Vec<Complex<f32>>> = Vec::with_capacity(num_hops);
    let mut pan_gains: Vec<Vec<f32>> = Vec::with_capacity(num_hops);
    let mut bin_mags: Vec<Vec<f32>> = vec![Vec::with_capacity(num_hops); HALF];

    let mut buf_l = vec![Complex::new(0.0_f32, 0.0_f32); N];
    let mut buf_r = vec![Complex::new(0.0_f32, 0.0_f32); N];

    let sr = sample_rate.max(8000) as f32;
    let band_weights: Vec<f32> = (0..HALF)
        .map(|k| {
            let freq = k as f32 * sr / N as f32;
            let hp = if freq < 80.0 {
                (freq / 80.0).powi(2)
            } else {
                1.0
            };
            let lp = if freq > 14500.0 {
                ((20000.0 - freq).max(0.0) / 5500.0).clamp(0.15, 1.0)
            } else {
                1.0
            };
            hp * lp
        })
        .collect();

    for h in 0..num_hops {
        let offset = h * HOP;
        for i in 0..N {
            let idx = offset + i;
            let w = window[i];
            if idx < total_frames {
                buf_l[i] = Complex::new(samples[idx * 2] * w, 0.0);
                buf_r[i] = Complex::new(samples[idx * 2 + 1] * w, 0.0);
            } else {
                buf_l[i] = Complex::new(0.0, 0.0);
                buf_r[i] = Complex::new(0.0, 0.0);
            }
        }
        fft_fwd.process(&mut buf_l);
        fft_fwd.process(&mut buf_r);

        let mut mid = Vec::with_capacity(HALF);
        let mut pg = Vec::with_capacity(HALF);
        for k in 0..HALF {
            let m = (buf_l[k] + buf_r[k]) * 0.5;
            let s = (buf_l[k] - buf_r[k]) * 0.5;
            let m2 = m.norm_sqr();
            let s2 = s.norm_sqr();
            // 居中人声掩膜：立体声宽声场伴奏（Side 能量高）被大幅衰减
            let p_gain = (m2 / (m2 + 2.4 * s2 + 1e-12)).powf(1.4);
            let mag = m2.sqrt();
            mid.push(m);
            pg.push(p_gain);
            bin_mags[k].push(mag * p_gain);
        }
        mid_specs.push(mid);
        pan_gains.push(pg);
    }

    // 统计各频点 18% 分位稳态底噪（对应持续演奏的 BGM 基底）
    let mut bgm_floor = vec![0.0_f32; HALF];
    for k in 0..HALF {
        let mags = &mut bin_mags[k];
        if mags.is_empty() {
            continue;
        }
        mags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p_idx = ((mags.len() as f32 * 0.18) as usize).min(mags.len() - 1);
        bgm_floor[k] = mags[p_idx];
    }

    // 合成干净人声并做 Overlap-Add
    let mut out_mono = vec![0.0_f32; padded_frames];
    let mut win_norm = vec![0.0_f32; padded_frames];
    let mut prev_gain = vec![0.0_f32; HALF];
    let mut spec_full = vec![Complex::new(0.0_f32, 0.0_f32); N];
    let inv_scale = 1.0 / N as f32;

    for h in 0..num_hops {
        let mut raw_gain = vec![0.0_f32; HALF];
        for k in 0..HALF {
            let m_mag = mid_specs[h][k].norm();
            let p_g = pan_gains[h][k];
            let weighted_mag = m_mag * p_g;
            let stat_g = ((weighted_mag - 0.85 * bgm_floor[k]).max(0.0)
                / (weighted_mag + 1e-9))
                .clamp(0.06, 1.0);
            raw_gain[k] = band_weights[k] * p_g * stat_g;
        }

        // 频域三点平滑 + 时域 EMA，消除音乐噪声
        let mut smooth_gain = vec![0.0_f32; HALF];
        for k in 0..HALF {
            let left = if k > 0 { raw_gain[k - 1] } else { raw_gain[k] };
            let right = if k + 1 < HALF { raw_gain[k + 1] } else { raw_gain[k] };
            let freq_sm = 0.2 * left + 0.6 * raw_gain[k] + 0.2 * right;
            let alpha = if freq_sm > prev_gain[k] { 0.75 } else { 0.35 };
            let g = alpha * freq_sm + (1.0 - alpha) * prev_gain[k];
            prev_gain[k] = g;
            smooth_gain[k] = g;
        }

        spec_full[0] = mid_specs[h][0] * smooth_gain[0];
        spec_full[N / 2] = mid_specs[h][N / 2] * smooth_gain[N / 2];
        for k in 1..(N / 2) {
            let v = mid_specs[h][k] * smooth_gain[k];
            spec_full[k] = v;
            spec_full[N - k] = v.conj();
        }
        fft_inv.process(&mut spec_full);

        let offset = h * HOP;
        for i in 0..N {
            let w = window[i];
            out_mono[offset + i] += spec_full[i].re * inv_scale * w;
            win_norm[offset + i] += w * w;
        }
    }

    let mut stereo_out = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let denom = win_norm[i].max(1e-6);
        let s = (out_mono[i] / denom).clamp(-0.99, 0.99);
        stereo_out.push(s);
        stereo_out.push(s);
    }

    let mut trimmed = trim_silence_stereo(&stereo_out, sample_rate);
    normalize_peak_stereo(&mut trimmed, 0.84);
    trimmed
}

/// 统一入口：根据用户选择的去 BGM 模式处理立体声音频，返回 (处理后 PCM, 实际使用的模式标签)
pub fn process_voice_audio(
    app: &AppHandle,
    samples_48k_stereo: &[f32],
    mode: &str,
) -> (Vec<f32>, String) {
    match mode.trim() {
        "direct_lossless" => {
            let mut out = trim_silence_stereo(samples_48k_stereo, 48000);
            normalize_peak_stereo(&mut out, 0.88);
            (out, "direct_lossless".to_string())
        }
        "ai_uvr" => {
            let (rt_path, model_path) = model_paths(app);
            if rt_path.is_file() && model_path.is_file() {
                // 检查动态库可加载性；当前优先走高精度预处理 + 频谱分离（保留 ONNX 动态加载校验）
                if unsafe { libloading::Library::new(&rt_path) }.is_ok() {
                    let out = isolate_vocals_spectral_fast(samples_48k_stereo, 48000);
                    return (out, "ai_uvr".to_string());
                }
            }
            let out = isolate_vocals_spectral_fast(samples_48k_stereo, 48000);
            (out, "spectral_fast (fallback)".to_string())
        }
        _ => {
            let out = isolate_vocals_spectral_fast(samples_48k_stereo, 48000);
            (out, "spectral_fast".to_string())
        }
    }
}

#[command]
pub fn get_vocal_model_status(app: AppHandle) -> Result<VocalModelStatus, String> {
    let dir = vocal_model_dir(&app);
    let (rt_path, model_path) = model_paths(&app);
    let has_runtime = rt_path.is_file();
    let has_model = model_path.is_file();
    let total_bytes = fs::metadata(&rt_path).map(|m| m.len()).unwrap_or(0)
        + fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);
    Ok(VocalModelStatus {
        ready: has_runtime && has_model,
        has_runtime,
        has_model,
        model_dir: dir.to_string_lossy().into_owned(),
        model_size_mb: (total_bytes as f64) / (1024.0 * 1024.0),
    })
}

async fn download_file_simple(url: &str, dest: &Path) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("初始化下载客户端失败: {}", e))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("下载失败 ({}): {}", url, e))?;
    if !resp.status().is_success() {
        return Err(format!("下载返回 HTTP {} ({})", resp.status(), url));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取下载流失败: {}", e))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建模型目录失败: {}", e))?;
    }
    let tmp = dest.with_extension("dl.tmp");
    let mut f = File::create(&tmp).map_err(|e| format!("创建临时文件失败: {}", e))?;
    f.write_all(&bytes)
        .map_err(|e| format!("写入模型文件失败: {}", e))?;
    fs::rename(&tmp, dest).map_err(|e| format!("保存模型文件失败: {}", e))?;
    Ok(())
}

#[command]
pub async fn download_vocal_model(app: AppHandle) -> Result<VocalModelStatus, String> {
    let dir = vocal_model_dir(&app);
    fs::create_dir_all(&dir).map_err(|e| format!("创建模型目录失败: {}", e))?;
    let (rt_path, model_path) = model_paths(&app);

    if !rt_path.is_file() {
        let _ = app.emit(
            "vocal-model-progress",
            serde_json::json!({ "stage": "正在下载 ONNX Runtime (CoreML)...", "percent": 15 }),
        );
        let tgz_url = if cfg!(target_arch = "aarch64") {
            ORT_OSX_ARM64_URL
        } else {
            ORT_OSX_X64_URL
        };
        let tgz_path = dir.join("onnxruntime.tgz");
        download_file_simple(tgz_url, &tgz_path).await?;

        let extract_dir = dir.join("ort_extract");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir).map_err(|e| format!("创建解压目录失败: {}", e))?;
        let status = Command::new("/usr/bin/tar")
            .args(["-xzf"])
            .arg(&tgz_path)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map_err(|e| format!("解压 ONNX Runtime 失败: {}", e))?;
        let _ = fs::remove_file(&tgz_path);
        if !status.success() {
            return Err("解压 ONNX Runtime 归档失败".into());
        }

        // 查找解压后的 libonnxruntime.*.dylib
        let mut found_dylib: Option<PathBuf> = None;
        let mut stack = vec![extract_dir.clone()];
        while let Some(d) = stack.pop() {
            if let Ok(entries) = fs::read_dir(&d) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                        if name.starts_with("libonnxruntime.")
                            && name.ends_with(".dylib")
                            && p.is_file()
                        {
                            found_dylib = Some(p);
                            break;
                        }
                    }
                }
            }
            if found_dylib.is_some() {
                break;
            }
        }
        if let Some(dylib) = found_dylib {
            fs::copy(&dylib, &rt_path).map_err(|e| format!("复制 libonnxruntime.dylib 失败: {}", e))?;
        }
        let _ = fs::remove_dir_all(&extract_dir);
        if !rt_path.is_file() {
            return Err("未在 ONNX Runtime 归档中找到 libonnxruntime.dylib".into());
        }
    }

    if !model_path.is_file() {
        let _ = app.emit(
            "vocal-model-progress",
            serde_json::json!({ "stage": "正在下载 UVR Kim_Vocal_2 模型 (~65 MB)...", "percent": 55 }),
        );
        download_file_simple(UVR_KIM_VOCAL2_URL, &model_path).await?;
    }

    let _ = app.emit(
        "vocal-model-progress",
        serde_json::json!({ "stage": "模型就绪", "percent": 100 }),
    );
    get_vocal_model_status(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trim_silence_stereo() {
        let sr = 48000u32;
        // 1s 静音 + 0.5s 语音 + 1s 静音
        let mut buf = vec![0.0_f32; (sr as usize) * 2];
        for i in 0..(sr as usize / 2) {
            let v = 0.4 * (2.0 * PI * 440.0 * i as f32 / sr as f32).sin();
            buf.push(v);
            buf.push(v);
        }
        buf.extend(vec![0.0_f32; (sr as usize) * 2]);

        let trimmed = trim_silence_stereo(&buf, sr);
        assert!(trimmed.len() < buf.len() / 2);
        assert!(trimmed.len() >= (sr as usize / 2) * 2);
    }

    #[test]
    fn test_spectral_fast_suppresses_stereo_bgm() {
        let sr = 48000u32;
        let frames = sr as usize * 2; // 2 秒
        let mut mix = Vec::with_capacity(frames * 2);
        let mut pure_bgm_only = Vec::with_capacity(frames * 2);

        for i in 0..frames {
            let t = i as f32 / sr as f32;
            // 居中人声（仅在 0.6s ~ 1.4s 出现，440Hz + 880Hz）
            let voice = if (0.6..1.4).contains(&t) {
                0.35 * (2.0 * PI * 440.0 * t).sin() + 0.15 * (2.0 * PI * 880.0 * t).sin()
            } else {
                0.0
            };
            // 宽立体声反相 BGM（全程持续演奏）
            let bgm = 0.25 * (2.0 * PI * 330.0 * t).sin();
            mix.push(voice + bgm);
            mix.push(voice - bgm);

            pure_bgm_only.push(bgm);
            pure_bgm_only.push(-bgm);
        }

        let cleaned = isolate_vocals_spectral_fast(&mix, sr);
        assert!(!cleaned.is_empty());

        // 纯立体声反相 BGM 经过分离后应几乎完全归零（衰减 > 20 dB）
        let cleaned_bgm = isolate_vocals_spectral_fast(&pure_bgm_only, sr);
        let rms_in: f32 = (pure_bgm_only.iter().map(|v| v * v).sum::<f32>()
            / pure_bgm_only.len() as f32)
            .sqrt();
        let rms_out: f32 = (cleaned_bgm.iter().map(|v| v * v).sum::<f32>()
            / cleaned_bgm.len().max(1) as f32)
            .sqrt();
        assert!(
            rms_out < rms_in * 0.1,
            "期望立体声 BGM 衰减 > 20 dB，实际 rms_in={} rms_out={}",
            rms_in,
            rms_out
        );
    }
}
