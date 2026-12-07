//! api.rs — basalt 服务的 HTTP 客户端
//!
//! 全部接口对齐 SPEC.md 第 3.3 节（Base: http://127.0.0.1:8081）。
//! 所有公开函数返回 Result<T, String>，错误信息为人类可读中文。
//!
//! 说明：Cargo.toml 中 reqwest 只启用了 json + rustls-tls（未启用 stream
//! feature），因此 SSE 流读取用 Response::chunk() 循环实现——与 bytes_stream
//! 等价，都是逐块拉取响应体后按行解析。

use crate::state::{HealthInfo, SlotInfo, StatusSnapshot};
use std::time::Duration;

/// basalt 服务地址（SPEC 3.3）
pub const BASE_URL: &str = "http://127.0.0.1:8081";

// ---------------------------------------------------------------------------
// 客户端构造
// ---------------------------------------------------------------------------

/// 创建共享 HTTP 客户端：连接超时 5 秒、整体超时 8 秒、不走任何代理
pub fn new_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .no_proxy()
        .build()
        .expect("reqwest 客户端构建失败（TLS 后端或系统配置异常）")
}

/// 创建 SSE 流专用客户端：只设连接超时，不设整体 timeout
/// （SSE 是长连接，若套用 new_client() 的 8 秒总超时，流会被定时掐断）
pub fn new_stream_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .expect("reqwest SSE 客户端构建失败")
}

/// 把 reqwest 错误转成人类可读中文
fn translate_err(e: reqwest::Error, url: &str) -> String {
    if e.is_connect() {
        format!("basalt 服务未启动（{BASE_URL} 无响应）")
    } else if e.is_timeout() {
        format!("basalt 服务响应超时（请求 {url} 超过 8 秒）")
    } else {
        format!("basalt 服务请求失败（{url}）：{e}")
    }
}

/// 统一处理 HTTP 状态码：非 2xx 时读出响应体拼进错误信息
async fn check_status(resp: reqwest::Response, url: &str) -> Result<reqwest::Response, String> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let body = body.trim();
    if body.is_empty() {
        Err(format!("basalt 服务返回错误（{url}）：HTTP {status}"))
    } else {
        Err(format!("basalt 服务返回错误（{url}）：HTTP {status} — {body}"))
    }
}

// ---------------------------------------------------------------------------
// GET 接口
// ---------------------------------------------------------------------------

/// GET /health —— 轻量健康检查（SPEC 3.4）
pub async fn get_health(client: &reqwest::Client) -> Result<HealthInfo, String> {
    let url = format!("{BASE_URL}/health");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.json::<HealthInfo>()
        .await
        .map_err(|e| format!("解析 /health 响应失败：{e}"))
}

/// GET /v1/status —— 完整状态快照，托盘主数据源（SPEC 3.5）
pub async fn get_status(client: &reqwest::Client) -> Result<StatusSnapshot, String> {
    let url = format!("{BASE_URL}/v1/status");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.json::<StatusSnapshot>()
        .await
        .map_err(|e| format!("解析 /v1/status 响应失败：{e}"))
}

/// GET /slots —— 64 个槽位数组（SPEC 3.6）
pub async fn get_slots(client: &reqwest::Client) -> Result<Vec<SlotInfo>, String> {
    let url = format!("{BASE_URL}/slots");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.json::<Vec<SlotInfo>>()
        .await
        .map_err(|e| format!("解析 /slots 响应失败：{e}"))
}

/// GET /api/logs —— 拉取日志文本，只保留最后 n 行
/// `/api/logs` 的一条日志。
///
/// 真实返回结构（实测）：
/// ```json
/// {"lines":[{"id":413,"t":1796619327.326,"src":"eng","lvl":"info","msg":"..."}],"last":712}
/// ```
/// `id` 单调递增，是增量拉取的依据 —— 记住上次见到的最大 id，
/// 下次只要比它大的，就不会重复刷屏、也不会漏。
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
pub struct LogLine {
    pub id: u64,
    /// Unix 时间戳（秒，带小数）
    pub t: f64,
    /// 来源：srv = 服务层，eng = 引擎层
    #[serde(default)]
    pub src: String,
    /// 级别：info / warn / error
    #[serde(default)]
    pub lvl: String,
    pub msg: String,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct LogResponse {
    #[serde(default)]
    pub lines: Vec<LogLine>,
    /// 服务端当前最大 id，可用来初始化游标
    #[serde(default)]
    pub last: u64,
}

/// 拉取 basalt 的服务端日志（结构化）。
///
/// 重要：这个接口返回的是 JSON，不是纯文本。旧实现用 `resp.text()` 按行切，
/// 得到的是整坨 JSON 字符串，前端显示成 `{"lines":[{"id":413...`，完全不可读。
pub async fn get_logs(client: &reqwest::Client) -> Result<LogResponse, String> {
    let url = format!("{BASE_URL}/api/logs");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.json::<LogResponse>()
        .await
        .map_err(|e| format!("解析 /api/logs 响应失败：{e}"))
}

/// 只要最后 n 条（保留旧签名，供不需要增量的场景使用）。
pub async fn get_logs_tail(client: &reqwest::Client, n: usize) -> Result<String, String> {
    let d = get_logs(client).await?;
    let start = d.lines.len().saturating_sub(n);
    Ok(d.lines[start..]
        .iter()
        .map(|l| format!("[{}] {}", l.lvl, l.msg))
        .collect::<Vec<_>>()
        .join("\n"))
}

// ---------------------------------------------------------------------------
// POST 接口（body 一律传 {}）
// ---------------------------------------------------------------------------

/// POST 通用辅助：发送空 JSON body 的 POST 请求，返回响应文本
async fn post_empty(client: &reqwest::Client, path: &str) -> Result<String, String> {
    let url = format!("{BASE_URL}{path}");
    let resp = client
        .post(&url)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.text()
        .await
        .map_err(|e| format!("读取 {path} 响应失败：{e}"))
}

/// POST /v1/load —— 加载模型（返回 {"status":"loaded"}）
pub async fn post_load(client: &reqwest::Client) -> Result<String, String> {
    post_empty(client, "/v1/load").await
}

/// POST /v1/unload —— 卸载模型（返回 {"status":"unloaded"}）
pub async fn post_unload(client: &reqwest::Client) -> Result<String, String> {
    post_empty(client, "/v1/unload").await
}

/// POST 通用辅助：带 JSON body。用于 /models/load|unload 这类必须指定目标的端点。
async fn post_json(
    client: &reqwest::Client,
    path: &str,
    body: serde_json::Value,
) -> Result<String, String> {
    let url = format!("{BASE_URL}{path}");
    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    resp.text()
        .await
        .map_err(|e| format!("读取 {path} 响应失败：{e}"))
}

// ---------------------------------------------------------------------------
// 模型列表与切换
// ---------------------------------------------------------------------------

/// `/v1/models` 里的单个模型条目（OpenAI 形状）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ApiModel {
    /// 模型 id，也是 load/unload 时要传的名字
    pub id: String,
    /// 是否处于睡眠状态（释放了显存但仍在列表里）
    #[serde(default)]
    pub asleep: Option<bool>,
    /// `{"value": "loaded"}` / `{"value": "unloaded"}` 之类
    #[serde(default)]
    pub status: Option<serde_json::Value>,
    /// `{"n_ctx": 262144}`
    #[serde(default)]
    pub meta: Option<serde_json::Value>,
}

/// 响应同时有 `data` 和 `models` 两个等价字段，取 `data` 即可。
#[derive(serde::Deserialize)]
struct ModelListResp {
    #[serde(default)]
    data: Vec<ApiModel>,
    #[serde(default)]
    models: Vec<ApiModel>,
}

/// GET /v1/models —— 列出配置里定义的所有模型。
///
/// 注意：这里只返回 **basalt_config.json 的 models 数组里配过的** 模型。
/// 光把 .basalt 文件丢进 models/ 目录不会出现在这个列表里，必须先写进配置。
pub async fn get_models(client: &reqwest::Client) -> Result<Vec<ApiModel>, String> {
    let url = format!("{BASE_URL}/v1/models");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    let resp = check_status(resp, &url).await?;
    let parsed: ModelListResp = resp
        .json()
        .await
        .map_err(|e| format!("解析 /v1/models 响应失败：{e}"))?;

    let list = if !parsed.data.is_empty() {
        parsed.data
    } else {
        parsed.models
    };
    Ok(list)
}

/// POST /models/load {"model": "<id>"} —— 按名字加载指定模型。
pub async fn post_model_load(client: &reqwest::Client, name: &str) -> Result<String, String> {
    post_json(client, "/models/load", serde_json::json!({ "model": name })).await
}

/// POST /models/unload {"model": "<id>"} —— 按名字卸载指定模型。
pub async fn post_model_unload(client: &reqwest::Client, name: &str) -> Result<String, String> {
    post_json(client, "/models/unload", serde_json::json!({ "model": name })).await
}

/// POST /sleep —— 睡眠，释放显存（返回 {"status":"asleep"}）
pub async fn post_sleep(client: &reqwest::Client) -> Result<String, String> {
    post_empty(client, "/sleep").await
}

/// POST /wake —— 唤醒（返回 {"status":"awake"}）
pub async fn post_wake(client: &reqwest::Client) -> Result<String, String> {
    post_empty(client, "/wake").await
}

// ---------------------------------------------------------------------------
// SSE 状态流（SPEC 3.3：GET /api/state/stream，event: state + JSON）
// ---------------------------------------------------------------------------

/// 监听 GET /api/state/stream 的 SSE 状态流，把每帧 `event: state` 的 JSON
/// 解析成 StatusSnapshot 后送入 channel。
///
/// 帧格式处理：
/// - SSE 帧之间以空行分隔；
/// - 以 ':' 开头的行是注释（心跳），跳过；
/// - `event: state` 记录事件名，`data: {...}` 累积数据行；
/// - 遇到空行（帧结束）且事件名为 state 时，解析 data 并发送。
///
/// 用 Response::chunk() 逐块读取（Cargo.toml 未启用 reqwest 的 stream
/// feature，bytes_stream 不可用；chunk() 是等价的流式读取方式）。
/// channel 关闭（接收端 drop）时函数正常返回 Ok。
pub async fn stream_state(
    client: &reqwest::Client,
    tx: tokio::sync::mpsc::Sender<StatusSnapshot>,
) -> Result<(), String> {
    let url = format!("{BASE_URL}/api/state/stream");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| translate_err(e, &url))?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!("basalt 服务返回错误（{url}）：HTTP {status}"));
    }

    let mut resp = resp;
    // 跨 chunk 的行缓冲：SSE 的一行可能被 chunk 边界切断
    let mut buf = String::new();
    // 当前帧累积的数据行（data: 可能多行）
    let mut data_lines: Vec<String> = Vec::new();
    // 当前帧的事件名
    let mut event_name = String::new();

    loop {
        // 逐块读取响应体；None 表示流结束
        let chunk = match resp.chunk().await {
            Ok(Some(c)) => c,
            Ok(None) => break, // 流正常结束
            Err(e) => return Err(format!("SSE 状态流读取失败：{e}")),
        };
        // UTF-8 损失转换兜底（SSE 规定 UTF-8，正常不会出问题）
        buf.push_str(&String::from_utf8_lossy(&chunk));

        // 按行消费缓冲区，保留最后一段不完整的行
        while let Some(pos) = buf.find('\n') {
            let mut line = buf[..pos].to_string();
            buf.drain(..=pos);
            // 去掉行尾 \r（CRLF 兼容）
            if line.ends_with('\r') {
                line.pop();
            }

            if line.is_empty() {
                // 空行 = 帧结束：处理当前帧
                if event_name == "state" && !data_lines.is_empty() {
                    let data = data_lines.join("\n");
                    match serde_json::from_str::<StatusSnapshot>(&data) {
                        Ok(snap) => {
                            // 接收端已关闭则停止读流
                            if tx.send(snap).await.is_err() {
                                return Ok(());
                            }
                        }
                        Err(e) => {
                            // 单帧解析失败不中断整个流，丢弃该帧继续
                            eprintln!("SSE state 帧解析失败：{e}（数据：{data}）");
                        }
                    }
                }
                data_lines.clear();
                event_name.clear();
            } else if line.starts_with(':') {
                // 注释行（心跳），跳过
                continue;
            } else if let Some(v) = line.strip_prefix("event:") {
                event_name = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("data:") {
                data_lines.push(v.trim_start().to_string());
            }
            // 其他字段（id:、retry: 等）忽略
        }
    }
    Ok(())
}