//! state.rs — Basalt Manager 共享状态与数据类型定义
//!
//! 所有 serde 结构严格对齐 SPEC.md 第 5.3 节，以及第 3.4（/health）、
//! 3.5（/v1/status）、3.6（/slots）节的真实返回。
//!
//! 容错原则：
//! 1. 可空字段一律 Option<T>（percent、swap、last_timings、ttft_s、tok_s 等空闲时可能为 null）；
//! 2. 不加 deny_unknown_fields，服务端返回额外字段时照常反序列化；
//! 3. JSON 里整数可能写成 8.0 / 26126.0 这种带小数点的形式，整数字段统一用
//!    flex 反序列化器兜底（整数、浮点、数字字符串都能转）；
//! 4. 结构不确定的字段（accept_pos、accept_hist、started、hit 等）用 serde_json::Value 兜底。

use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// 容错反序列化辅助
// ---------------------------------------------------------------------------

mod flex {
    //! 数字容错工具：把任意 JSON 数字（含 8.0 这种浮点写法）转成整数/浮点。
    use serde::de::Error;
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    /// 任意数字/数字字符串 → u64（浮点会截断小数部分）
    fn value_to_u64(v: &Value) -> Option<u64> {
        match v {
            Value::Number(n) => n
                .as_u64()
                .or_else(|| n.as_f64().map(|f| f as u64)),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }

    /// 任意数字/数字字符串 → f64
    fn value_to_f64(v: &Value) -> Option<f64> {
        match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    /// 非 Option 的 u64 字段：容忍 8、8.0、"8" 三种写法
    pub fn u64_flex<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let v = Value::deserialize(d)?;
        value_to_u64(&v)
            .ok_or_else(|| D::Error::custom(format!("期望整数，实际收到：{v}")))
    }

    /// 非 Option 的 u32 字段：同上
    pub fn u32_flex<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let v = Value::deserialize(d)?;
        value_to_u64(&v)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| D::Error::custom(format!("期望 0~2^32 的整数，实际收到：{v}")))
    }

    /// Option<u64> 字段：null / 缺失 / 8 / 8.0 / "8" 都能处理
    pub fn opt_u64_flex<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
        let v = Option::<Value>::deserialize(d)?;
        match v {
            None => Ok(None),
            Some(val) => value_to_u64(&val)
                .map(Some)
                .ok_or_else(|| D::Error::custom(format!("期望整数或 null，实际收到：{val}"))),
        }
    }

    /// Option<f64> 字段：null / 8 / 8.0 / "8.0" 都能处理
    pub fn opt_f64_flex<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        let v = Option::<Value>::deserialize(d)?;
        match v {
            None => Ok(None),
            Some(val) => value_to_f64(&val)
                .map(Some)
                .ok_or_else(|| D::Error::custom(format!("期望浮点数或 null，实际收到：{val}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// /v1/status（SPEC 3.5 + 5.3）—— 托盘主数据源
// ---------------------------------------------------------------------------

/// GET /v1/status 的完整快照（托盘气泡与状态面板全部字段从这里取）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StatusSnapshot {
    pub service: String,
    pub model: String,
    pub loaded: bool,
    pub loading: bool,
    /// 加载进度 0-100；空闲/未加载时为 null
    #[serde(default, deserialize_with = "flex::opt_f64_flex")]
    pub percent: Option<f64>,
    pub engine: String,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub uptime_s: u64,
    pub context: ContextInfo,
    pub concurrency: Concurrency,
    pub activity: Activity,
    pub machine: Machine,
    // —— 以下为真实返回中出现、但 SPEC 5.3 未列出的附加字段，全部可缺省 ——
    /// 是否处于睡眠状态
    #[serde(default)]
    pub asleep: Option<bool>,
    /// 最近一次推理耗时统计，空闲时为 null，结构不定用 Value 兜底
    #[serde(default)]
    pub last_timings: Option<serde_json::Value>,
    /// 模型列表（OpenAI 格式），结构不定用 Value 兜底
    #[serde(default)]
    pub models: Option<Vec<serde_json::Value>>,
    /// 交换区信息，空闲时为 null
    #[serde(default)]
    pub swap: Option<serde_json::Value>,
    /// 启动信息，稳定运行时为 null
    #[serde(default)]
    pub startup: Option<serde_json::Value>,
}

/// status.context —— 上下文配置
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ContextInfo {
    #[serde(deserialize_with = "flex::u64_flex")]
    pub native: u64,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub max_positions: u64,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub elastic_kv_ceiling: u64,
}

/// status.concurrency —— 并发槽位统计
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Concurrency {
    #[serde(deserialize_with = "flex::u32_flex")]
    pub serving: u32,
    #[serde(deserialize_with = "flex::u32_flex")]
    pub running: u32,
    #[serde(deserialize_with = "flex::u32_flex")]
    pub queued: u32,
}

/// status.activity —— 请求活动统计
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Activity {
    #[serde(deserialize_with = "flex::u64_flex")]
    pub requests: u64,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub in_flight: u64,
    /// 最近一次请求的 unix 时间戳（真实返回里有，SPEC 5.3 未列，可缺省）
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub last_request_at: Option<u64>,
}

/// status.machine —— 机器资源快照
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Machine {
    /// 采样时间戳（unix 秒，JSON 里是整数，用 f64 接收）
    pub at: f64,
    pub gpu: GpuInfo,
    pub ram: RamInfo,
}

/// machine.gpu —— 显卡信息（used_mib 实测形如 26126.0，必须用 f64）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GpuInfo {
    pub name: String,
    pub used_mib: f64,
    pub total_mib: f64,
    #[serde(deserialize_with = "flex::u32_flex")]
    pub util_pct: u32,
    #[serde(deserialize_with = "flex::u32_flex")]
    pub temp_c: u32,
    pub power_w: f64,
}

/// machine.ram —— 内存信息
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RamInfo {
    pub used_gib: f64,
    pub total_gib: f64,
}

// ---------------------------------------------------------------------------
// /health（SPEC 3.4）
// ---------------------------------------------------------------------------

/// GET /health 的轻量健康检查返回
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HealthInfo {
    pub status: String,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub max_context: u64,
    pub model: String,
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub api_key: bool,
    #[serde(default)]
    pub loaded: bool,
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub service: String,
    /// 加载进度 0-100；未加载时为 null
    #[serde(default, deserialize_with = "flex::opt_f64_flex")]
    pub percent: Option<f64>,
    /// 交换区信息，空闲时为 null
    #[serde(default)]
    pub swap: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// /slots（SPEC 3.6）—— 共 23 个字段，字段名与顺序严格对齐
// ---------------------------------------------------------------------------

/// GET /slots 数组中的单个槽位（实测 64 项）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SlotInfo {
    #[serde(deserialize_with = "flex::u64_flex")]
    pub id: u64,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub n_ctx: u64,
    pub is_processing: bool,
    /// idle / processing / queued 等
    pub state: String,
    /// 占用的 API 类型，空闲时为 null
    #[serde(default)]
    pub api: Option<String>,
    /// 占用的模型名，空闲时为 null
    #[serde(default)]
    pub model: Option<String>,
    /// 生成速度 tok/s，空闲时为 null 或 0.0
    #[serde(default, deserialize_with = "flex::opt_f64_flex")]
    pub tok_s: Option<f64>,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub generated: u64,
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub max_tokens: Option<u64>,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub prompt_tokens: u64,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub prefill_done: u64,
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub reused: Option<u64>,
    /// 首 token 延迟（秒），空闲时为 null
    #[serde(default, deserialize_with = "flex::opt_f64_flex")]
    pub ttft_s: Option<f64>,
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub draft_len: Option<u64>,
    #[serde(deserialize_with = "flex::u64_flex")]
    pub ctx_used: u64,
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub drafts_offered: Option<u64>,
    #[serde(default, deserialize_with = "flex::opt_u64_flex")]
    pub drafts_accepted: Option<u64>,
    /// 开始时间（结构不定，用 Value 兜底）
    #[serde(default)]
    pub started: Option<serde_json::Value>,
    /// 请求路径，空闲时为 null
    #[serde(default)]
    pub path: Option<String>,
    /// prompt 处理耗时（毫秒），空闲时为 null
    #[serde(default, deserialize_with = "flex::opt_f64_flex")]
    pub prompt_ms: Option<f64>,
    /// 投机采样按位置接受率，结构不定，用 Value 兜底
    #[serde(default)]
    pub accept_pos: Option<serde_json::Value>,
    /// 投机采样接受历史，结构不定，用 Value 兜底
    #[serde(default)]
    pub accept_hist: Option<serde_json::Value>,
    /// 缓存命中信息，结构不定，用 Value 兜底
    #[serde(default)]
    pub hit: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// basalt_config.json 引用结构（SPEC 3.2，可选）
// ---------------------------------------------------------------------------

/// basalt_config.json 的顶层结构（只读引用，供状态面板展示；写入由 config.rs 负责）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BasaltConfigRef {
    #[serde(default, deserialize_with = "flex::u32_flex")]
    pub version: u32,
    #[serde(default)]
    pub models: Vec<BasaltModelRef>,
    #[serde(default)]
    pub engine: BasaltEngineRef,
    #[serde(default)]
    pub server: BasaltServerRef,
}

/// 配置文件中的单个模型条目
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BasaltModelRef {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub gpu: String,
    /// JSON 键为 "max-context"（带连字符）
    #[serde(default, rename = "max-context", deserialize_with = "flex::u64_flex")]
    pub max_context: u64,
    /// KV 缓存精度：int8 / fp16
    #[serde(default)]
    pub kv: String,
}

/// 配置文件中的 engine 段
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BasaltEngineRef {
    /// JSON 键为 "resident-experts"
    #[serde(default, rename = "resident-experts")]
    pub resident_experts: bool,
    /// JSON 键为 "vram-reserve-mib"
    #[serde(
        default,
        rename = "vram-reserve-mib",
        deserialize_with = "flex::u32_flex"
    )]
    pub vram_reserve_mib: u32,
}

/// 配置文件中的 server 段
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BasaltServerRef {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
}

// ---------------------------------------------------------------------------
// 聚合视图：托盘 / 面板用
// ---------------------------------------------------------------------------

/// 托盘与状态面板使用的聚合视图（从 StatusSnapshot 精简而来）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TrayState {
    /// 服务是否在运行（拿到过快照即视为运行）
    pub running: bool,
    /// 模型是否已加载
    pub loaded: bool,
    /// 是否正在加载
    pub loading: bool,
    /// 加载进度 0-100
    pub percent: Option<f64>,
    /// 当前模型名
    pub model: String,
    pub gpu_used_mib: f64,
    pub gpu_total_mib: f64,
    pub ram_used_gib: f64,
    pub ram_total_gib: f64,
    /// 原生上下文长度
    pub ctx_native: u64,
    /// 服务运行时长（秒）
    pub uptime_s: u64,
}

/// None = basalt 服务未启动（或还没拿到过快照），全部字段给默认空值
impl From<Option<&StatusSnapshot>> for TrayState {
    fn from(snap: Option<&StatusSnapshot>) -> Self {
        match snap {
            None => TrayState {
                running: false,
                loaded: false,
                loading: false,
                percent: None,
                model: String::new(),
                gpu_used_mib: 0.0,
                gpu_total_mib: 0.0,
                ram_used_gib: 0.0,
                ram_total_gib: 0.0,
                ctx_native: 0,
                uptime_s: 0,
            },
            Some(s) => TrayState {
                running: true,
                loaded: s.loaded,
                loading: s.loading,
                percent: s.percent,
                model: s.model.clone(),
                gpu_used_mib: s.machine.gpu.used_mib,
                gpu_total_mib: s.machine.gpu.total_mib,
                ram_used_gib: s.machine.ram.used_gib,
                ram_total_gib: s.machine.ram.total_gib,
                ctx_native: s.context.native,
                uptime_s: s.uptime_s,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Tauri 管理状态
// ---------------------------------------------------------------------------

/// Tauri 应用级共享状态（通过 app.manage() 注册，command 里用 State<AppState> 取用）
///
/// 注意：service 字段目前是 `Arc<tokio::sync::Mutex<()>>` 占位——service.rs 由
/// 另一个子代理编写，这里绝不猜别人的接口；整合层稍后把它替换成真正的
/// ServiceManager 句柄即可。
#[derive(Clone)]
pub struct AppState {
    /// 最近一次 /v1/status 快照；None = 服务未启动或尚未拉取
    pub snapshot: Arc<tokio::sync::Mutex<Option<StatusSnapshot>>>,
    /// 服务进程管理占位（整合层替换为 ServiceManager）
    pub service: Arc<tokio::sync::Mutex<()>>,
    /// 共享的 HTTP 客户端（见 api.rs::new_client）
    pub http: reqwest::Client,
}

impl AppState {
    /// 构造初始状态：快照为空、服务占位、HTTP 客户端按 api.rs 的超时配置创建
    pub fn new() -> Self {
        AppState {
            snapshot: Arc::new(tokio::sync::Mutex::new(None)),
            service: Arc::new(tokio::sync::Mutex::new(())),
            http: crate::api::new_client(),
        }
    }

    /// 更新缓存的状态快照
    pub async fn set_snapshot(&self, snap: StatusSnapshot) {
        *self.snapshot.lock().await = Some(snap);
    }

    /// 读取当前缓存快照的托盘聚合视图（None = 服务未启动）
    pub async fn tray_state(&self) -> TrayState {
        let guard = self.snapshot.lock().await;
        TrayState::from(guard.as_ref())
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}