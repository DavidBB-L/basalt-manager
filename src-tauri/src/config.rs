//! config.rs — basalt_config.json（v2 格式）的读写。
//!
//! 三条硬规则（来自 SPEC / basalt 官方文档）：
//! 1. 写入必须**原子**：先写 .tmp → fsync → rename 覆盖。绝不能直接覆写原文件——
//!    写一半断电/崩溃会留下半个 json，basalt 下次启动直接解析失败，服务起不来。
//! 2. **api-key 不进这个文件**（官方限制，只能命令行传），所以结构体里根本没有这个字段，
//!    从类型上杜绝误写。
//! 3. json 键名是连字符风格（max-context / vram-reserve-mib），Rust 字段用蛇形命名，
//!    靠 #[serde(rename = "...")] 一一对齐，序列化/反序列化都不许出差错。

use std::fs;
use std::io::Write;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 数据结构（字段名与 json 严格对齐）
// ---------------------------------------------------------------------------

/// answer-room 的取值：`"auto"` 或一个固定 token 数。
/// 用 untagged enum 让 serde 自动区分这两种 json 形态。
/// 注意：Auto 变体**不能**写成无数据的 unit 变体——serde 的 untagged
/// 枚举会把 unit 变体序列化成 null 而不是 "auto"，所以用携带字符串的变体。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnswerRoom {
    /// 字符串形态，合法值 "auto"
    Auto(String),
    /// 固定数字（0 = 不留）
    Tokens(u64),
}

impl AnswerRoom {
    /// "auto" 快捷构造
    pub fn auto() -> Self {
        AnswerRoom::Auto("auto".to_string())
    }
}

impl Default for AnswerRoom {
    fn default() -> Self {
        AnswerRoom::auto()
    }
}

/// models[] 里的一个模型条目。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelEntry {
    /// 模型文件路径，**相对于配置文件所在目录**
    pub model: String,
    /// GPU 编号或 "all"
    pub gpu: String,
    /// 最长上下文（token）。设置面板范围 8192 ~ 1048576，默认 262144
    #[serde(rename = "max-context")]
    pub max_context: u64,
    /// KV cache 精度："int8" / "fp16" 等
    pub kv: String,
    /// 并发槽位上限（1~64，默认跟随模型）。可选，缺省时不写入 json
    #[serde(rename = "max-running", skip_serializing_if = "Option::is_none")]
    pub max_running: Option<u32>,
    /// 思考/答案输出预留 token："auto" 或整数。可选
    #[serde(
        rename = "answer-room",
        skip_serializing_if = "Option::is_none"
    )]
    pub answer_room: Option<AnswerRoom>,
    /// 推理档位：none/low/medium/high/xhigh/max。可选
    #[serde(
        rename = "reasoning-effort",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning_effort: Option<String>,
}

impl ModelEntry {
    /// 当前部署的默认条目（Qwen4-35B-A3B-NVFP4，与现网 basalt_config.json 一致）。
    /// 配置文件损坏/字段缺失时用它兜底，保证 load 出来的配置仍然可用。
    pub fn deployed_default() -> Self {
        Self {
            model: r"models/Qwen4-35B-A3B-NVFP4.basalt".to_string(),
            gpu: "0".to_string(),
            max_context: 262144,
            kv: "int8".to_string(),
            max_running: None,
            answer_room: None,
            reasoning_effort: None,
        }
    }
}

/// engine 块
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineBlock {
    /// 专家权重常驻显存（MoE）。默认 true
    #[serde(rename = "resident-experts")]
    pub resident_experts: bool,
    /// 显存预留 MiB（设置面板范围 256~4096）。默认 1500
    #[serde(rename = "vram-reserve-mib")]
    pub vram_reserve_mib: u32,
}

impl Default for EngineBlock {
    fn default() -> Self {
        Self {
            resident_experts: true,
            vram_reserve_mib: 1500,
        }
    }
}

/// server 块
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerBlock {
    /// 监听地址，默认 0.0.0.0
    pub host: String,
    /// 监听端口（1024~65535），默认 8081
    pub port: u16,
}

impl Default for ServerBlock {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".to_string(),
            port: 8081,
        }
    }
}

/// 顶层配置（json v2 格式）。
///
/// 注意：**没有 api-key 字段**——官方限制 API key 不能写进配置文件，
/// 只能启动时命令行传参。这里刻意不定义该字段，从结构上防止误写。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BasaltConfig {
    /// 配置格式版本，当前 v2
    pub version: u32,
    /// 模型条目列表
    pub models: Vec<ModelEntry>,
    /// 引擎参数
    pub engine: EngineBlock,
    /// HTTP 服务参数
    pub server: ServerBlock,
}

impl Default for BasaltConfig {
    /// 默认值与 SPEC 第 7 节设置面板的默认列一致；
    /// models 默认为空列表——空配置没有意义，load() 在缺字段时会
    /// 用 deployed_default() 兜底一个可用条目。
    fn default() -> Self {
        Self {
            version: 2,
            models: Vec::new(),
            engine: EngineBlock::default(),
            server: ServerBlock::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// 读
// ---------------------------------------------------------------------------

/// 读取并解析 basalt_config.json。
///
/// 兜底策略：文件不存在或解析失败时返回 Err（调用方应提示用户），
/// 但**字段级缺失**由 #[serde(default)] + Default 实现自动补齐，
/// models 为空时补一个现网默认条目，保证拿到的配置永远可启动。
pub fn load() -> Result<BasaltConfig, String> {
    let paths = crate::settings::resolve()?;
    let path = paths.config.as_path();
    let shown = path.display().to_string();
    if !path.exists() {
        return Err(format!("配置文件不存在：{shown}"));
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("读取 {shown} 失败：{e}"))?;
    // serde 默认容忍未知字段（json 里多出来的键不会报错），符合 SPEC 要求
    let mut cfg: BasaltConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("解析 {shown} 失败：{e}（原始内容前 200 字符：{}）", raw.chars().take(200).collect::<String>()))?;
    // models 缺失/为空时兜底，避免保存出一份"无模型"的废配置
    if cfg.models.is_empty() {
        cfg.models.push(ModelEntry::deployed_default());
    }
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// 写（原子）
// ---------------------------------------------------------------------------

/// 原子保存配置。
///
/// 为什么必须原子写：配置文件的正确性是 basalt 能否启动的前提。
/// 如果直接 File::create 覆写原文件，write 中途断电/进程被杀会留下
/// 截断的半个 json，原配置就此报废。原子写的顺序是：
///   1. 写 basalt_config.json.tmp（同目录，保证同一文件系统，rename 才原子）
///   2. flush + fsync，把数据真正推到磁盘（不 fsync 的话 rename 原子性
///      只保证"文件指针"原子，数据块可能还没落盘，断电照样丢）
///   3. std::fs::rename 覆盖目标文件——Windows 上 std 的 rename 使用
///      MoveFileEx + MOVEFILE_REPLACE_EXISTING，是原子替换，
///      任何时刻读到的要么是旧完整文件、要么是新完整文件。
/// 任何一步失败都尽早返回 Err，原文件保持不动。
pub fn save(cfg: &BasaltConfig) -> Result<(), String> {
    let paths = crate::settings::resolve()?;
    let path = paths.config.as_path();
    let tmp = path.with_extension("json.tmp"); // basalt_config.json.tmp

    // 1. 序列化（pretty + 2 空格缩进，保持与官方示例一致的可读格式）
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("序列化配置失败：{}", e))?;

    // 2. 写临时文件并 fsync
    let mut file = fs::File::create(&tmp)
        .map_err(|e| format!("创建临时文件 {:?} 失败：{}", tmp, e))?;
    file.write_all(json.as_bytes())
        .map_err(|e| {
            let _ = fs::remove_file(&tmp); // 写失败清掉半截 tmp，别留垃圾
            format!("写临时文件失败：{}", e)
        })?;
    file.write_all(b"\n")
        .map_err(|e| format!("写临时文件失败：{}", e))?;
    file.flush()
        .map_err(|e| format!("flush 失败：{}", e))?;
    file.sync_all()
        .map_err(|e| format!("fsync 失败：{}", e))?;
    drop(file); // 显式关闭，确保句柄释放后再 rename

    // 3. 原子 rename 覆盖目标文件
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换 {} 失败：{}", path.display(), e)
    })?;

    Ok(())
}