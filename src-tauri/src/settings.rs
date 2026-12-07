//! settings.rs — Basalt Manager 自身的配置（basalt 装在哪）。
//!
//! 为什么要单独一个文件：这个应用本身不绑定任何具体机器。
//! basalt 的安装位置因人而异（有人放 C:\basalt，有人放 D 盘，有人在版本目录里），
//! 把这些路径硬编码进代码等于"只有作者自己的电脑能用"。
//!
//! 存放位置：`%APPDATA%\basalt-manager\settings.json`（非 Windows 退化为
//! `~/.config/basalt-manager/settings.json`）。
//! 刻意不放在程序目录：安装到 Program Files 时那里没有写权限。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 应用自身的设置。
///
/// 三个字段都允许留空 —— 留空就走自动探测，探测不到才报错并引导用户去设置页填写。
/// 这样"把 basalt 装在标准位置"的用户零配置可用。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Settings {
    /// basalt 安装根目录（`basalt_config.json` 所在处，也是子进程的工作目录）
    pub basalt_home: String,
    /// basalt.exe 的完整路径。留空则按 basalt_home 自动推断
    pub basalt_exe: String,
    /// CUDA 13 runtime DLL 目录。留空则依次尝试 `{basalt_home}\runtime` 和自动探测
    pub cuda_runtime_dir: String,
}

/// 设置文件的所在目录。
pub fn settings_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("basalt-manager");
        }
    }
    // 非 Windows 或无 APPDATA：退回 XDG 惯例
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("basalt-manager")
}

pub fn settings_path() -> PathBuf {
    settings_dir().join("settings.json")
}

/// 读设置。文件不存在或损坏都返回 Default，不让应用起不来 ——
/// 用户第一次运行时本来就是空配置，这不该当成错误。
pub fn load() -> Settings {
    let path = settings_path();
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

/// 保存设置（原子写，同 config.rs 的做法）。
pub fn save(s: &Settings) -> Result<(), String> {
    use std::io::Write;

    let dir = settings_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建配置目录 {} 失败：{e}", dir.display()))?;

    let path = dir.join("settings.json");
    let tmp = dir.join("settings.json.tmp");
    let json = serde_json::to_string_pretty(s)
        .map_err(|e| format!("序列化设置失败：{e}"))?;

    let mut f = std::fs::File::create(&tmp)
        .map_err(|e| format!("创建临时文件失败：{e}"))?;
    f.write_all(json.as_bytes())
        .map_err(|e| format!("写设置失败：{e}"))?;
    f.write_all(b"\n").map_err(|e| format!("写设置失败：{e}"))?;
    f.flush().map_err(|e| format!("flush 失败：{e}"))?;
    f.sync_all().map_err(|e| format!("fsync 失败：{e}"))?;
    drop(f);

    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换设置文件失败：{e}")
    })
}

/// 解析后的实际路径集合。
pub struct Paths {
    /// basalt 安装根目录
    pub home: PathBuf,
    /// basalt.exe
    pub exe: PathBuf,
    /// 配置文件
    pub config: PathBuf,
}

impl Paths {
    /// CUDA runtime 目录候选（按优先级）。
    ///
    /// basalt 0.7 需要 CUDA 13 的 cublas64_13.dll / cudart64_13.dll。
    /// 官方发布包自带 `runtime/`，所以绝大多数用户只靠第一条就够了；
    /// 后面几条是给"runtime 缺失、但系统里别处有这些 DLL"的情况兜底。
    pub fn cuda_candidates(&self, user_override: &str) -> Vec<PathBuf> {
        let mut v = Vec::new();
        let trimmed = user_override.trim();
        if !trimmed.is_empty() {
            v.push(PathBuf::from(trimmed));
        }
        v.push(self.home.join("runtime"));
        // 有些发行版把 runtime 放在版本子目录里
        v.push(self.home.join("basalt").join("runtime"));
        v
    }
}

/// 判断一个目录像不像 basalt 的安装根目录：要么有配置文件，要么有 bin 目录。
fn looks_like_basalt_home(p: &Path) -> bool {
    p.is_dir()
        && (p.join("basalt_config.json").is_file()
            || p.join("bin").is_dir()
            || p.join("basalt.exe").is_file())
}

/// 在常见位置里找 basalt。
///
/// 故意保持克制：只查几个合乎常理的位置，不做全盘扫描（那会拖慢启动、还可能卡在
/// 网络盘上）。找不到就返回 None，由调用方提示用户去设置页手填。
fn probe_common_homes() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(profile) = std::env::var("USERPROFILE") {
        candidates.push(PathBuf::from(&profile).join("basalt"));
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(&home).join("basalt"));
    }
    for drive in ["C", "D", "E", "H"] {
        candidates.push(PathBuf::from(format!(r"{drive}:\basalt")));
        candidates.push(PathBuf::from(format!(r"{drive}:\Basalt")));
    }
    // 当前工作目录下的 basalt（绿色部署常见）
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("basalt"));
    }

    candidates.into_iter().find(|p| looks_like_basalt_home(p))
}

/// 在 home 下找 basalt.exe。
///
/// 官方包的结构是 `<home>\basalt-vX.Y.Z-windows-x64\bin\basalt.exe`，
/// 版本号会变，所以不能写死，得扫一层版本目录。
fn find_exe(home: &Path) -> Option<PathBuf> {
    // 1) 直接放根目录
    let direct = home.join("basalt.exe");
    if direct.is_file() {
        return Some(direct);
    }
    // 2) <home>\bin\basalt.exe
    let in_bin = home.join("bin").join("basalt.exe");
    if in_bin.is_file() {
        return Some(in_bin);
    }
    // 3) <home>\<任意版本目录>\bin\basalt.exe
    if let Ok(entries) = std::fs::read_dir(home) {
        let mut found: Vec<PathBuf> = Vec::new();
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let cand = p.join("bin").join("basalt.exe");
            if cand.is_file() {
                found.push(cand);
            }
        }
        // 多个版本共存时取字典序最大的（通常是最新版本）
        found.sort();
        if let Some(last) = found.pop() {
            return Some(last);
        }
    }
    None
}

/// 解析出可用路径。失败时返回给用户看的说明（不是给开发看的报错）。
pub fn resolve() -> Result<Paths, String> {
    let s = load();

    // ── basalt 根目录 ────────────────────────────────────────────
    let home = {
        let configured = s.basalt_home.trim();
        if !configured.is_empty() {
            let p = PathBuf::from(configured);
            if !p.is_dir() {
                return Err(format!(
                    "设置里的 basalt 安装目录不存在：{}\n请在「设置」里重新指定。",
                    p.display()
                ));
            }
            p
        } else {
            probe_common_homes().ok_or_else(|| {
                "还没找到 basalt 安装目录。\n\
                 请到「设置」页填写 basalt 的安装路径（即包含 basalt_config.json 的那个目录）。"
                    .to_string()
            })?
        }
    };

    // ── basalt.exe ───────────────────────────────────────────────
    let exe = {
        let configured = s.basalt_exe.trim();
        if !configured.is_empty() {
            let p = PathBuf::from(configured);
            if !p.is_file() {
                return Err(format!(
                    "设置里的 basalt.exe 不存在：{}\n请在「设置」里重新指定。",
                    p.display()
                ));
            }
            p
        } else {
            find_exe(&home).ok_or_else(|| {
                format!(
                    "在 {} 下找不到 basalt.exe。\n\
                     请确认 basalt 已正确解压，或在「设置」里直接指定 basalt.exe 的完整路径。",
                    home.display()
                )
            })?
        }
    };

    let config = home.join("basalt_config.json");

    Ok(Paths { home, exe, config })
}

/// 只给 UI 展示用：不报错，探测到什么返回什么。
#[derive(Serialize)]
pub struct DetectedInfo {
    pub settings_path: String,
    pub basalt_home: String,
    pub basalt_exe: String,
    pub detected: bool,
}

pub fn detect_for_ui() -> DetectedInfo {
    let s = load();
    let resolved = resolve();
    match resolved {
        Ok(p) => DetectedInfo {
            settings_path: settings_path().display().to_string(),
            basalt_home: p.home.display().to_string(),
            basalt_exe: p.exe.display().to_string(),
            detected: true,
        },
        Err(_) => DetectedInfo {
            settings_path: settings_path().display().to_string(),
            basalt_home: s.basalt_home.clone(),
            basalt_exe: s.basalt_exe.clone(),
            detected: false,
        },
    }
}
