//! Basalt Manager —— 整合层
//!
//! 职责：
//! 1. 注册全部 Tauri command（前端 invoke 的入口）
//! 2. 装配托盘、后台状态轮询、窗口关闭行为
//! 3. 把托盘菜单事件接到 service 层
//!
//! 设计原则：本文件只做"连线"，业务逻辑都在 api/config/service/state/tray 各自的模块里。
//! 这样任何一块出问题都能单独替换，不会牵一发动全身。

pub mod api;
pub mod config;
pub mod service;
pub mod settings;
pub mod state;
pub mod tray;

use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use tauri::{AppHandle, Emitter, Listener, Manager, State};

use service::ServiceManager;
use state::{AppState, SlotInfo, StatusSnapshot, TrayState};
use tray::{ServiceStatus, TrayHandles};

/// 托盘句柄的容器。
///
/// 为什么要包一层 Mutex<Option<>>：托盘是在 setup 里创建的，而 Tauri 的 manage()
/// 要求类型先于值存在；用 Option 包一层就能"先占位、后填充"，也便于退出时安全释放。
pub struct TrayHolder(Mutex<Option<TrayHandles>>);

// ═══════════════════════════════════════════════════════════════
//  Tauri commands —— 前端 invoke 的入口
// ═══════════════════════════════════════════════════════════════

/// 拉取一次完整状态（GPU / 内存 / 并发 / 上下文）
#[tauri::command]
async fn get_status(state: State<'_, AppState>) -> Result<StatusSnapshot, String> {
    api::get_status(&state.http).await
}

/// 拉取 64 个槽位的明细
#[tauri::command]
async fn get_slots(state: State<'_, AppState>) -> Result<Vec<SlotInfo>, String> {
    api::get_slots(&state.http).await
}

/// 读配置文件（位置由 settings 解析）
#[tauri::command]
async fn get_config() -> Result<config::BasaltConfig, String> {
    config::load()
}

// ── 应用自身设置（basalt 装在哪）─────────────────────────────────

/// 读取设置并返回探测结果（给设置页展示用）
#[tauri::command]
async fn get_settings() -> Result<settings::DetectedInfo, String> {
    Ok(settings::detect_for_ui())
}

/// 保存设置。传空字符串表示"让程序自动探测"。
#[tauri::command]
async fn save_settings(s: settings::Settings) -> Result<(), String> {
    settings::save(&s)?;
    // 立刻回读验证：写入成功但路径不可用的话，用户必须马上知道，
    // 而不是等到点「启动服务」才报错。
    settings::resolve().map(|_| ())
}

// ── 模型列表与切换 ───────────────────────────────────────────────

/// 列出 basalt 配置里定义的所有模型。
#[tauri::command]
async fn list_models(state: State<'_, AppState>) -> Result<Vec<api::ApiModel>, String> {
    api::get_models(&state.http).await
}

/// 切换到指定模型。
///
/// basalt 的 /models/load 不支持"直接替换"，所以流程是：
/// 先把当前已加载的卸掉，再加载目标。
///
/// 这个操作会中断正在进行的推理请求，而且加载一个 30GB 级的模型通常要
/// 20~50 秒，期间服务不可用。所以前端必须做二次确认，不能一键静默执行。
#[tauri::command]
async fn switch_model(state: State<'_, AppState>, target: String) -> Result<String, String> {
    let target = target.trim().to_string();
    if target.is_empty() {
        return Err("目标模型名为空".to_string());
    }

    let client = &state.http;

    // 1) 先看当前都有谁在加载中
    let models = api::get_models(client).await?;

    let target_exists = models.iter().any(|m| m.id == target);
    if !target_exists {
        return Err(format!(
            "配置里没有名为 {target} 的模型。\n\
             要切换的模型必须先写进 basalt_config.json 的 models 数组。"
        ));
    }

    // 2) 目标已经是 loaded 状态就不用折腾了
    let target_loaded = models
        .iter()
        .find(|m| m.id == target)
        .and_then(|m| m.status.as_ref())
        .and_then(|s| s.get("value"))
        .and_then(|v| v.as_str())
        .map(|v| v == "loaded")
        .unwrap_or(false);

    if target_loaded {
        return Ok(format!("{target} 已经处于加载状态"));
    }

    // 3) 卸载其他已加载的模型，给目标腾显存
    let mut notes: Vec<String> = Vec::new();
    for m in &models {
        if m.id == target {
            continue;
        }
        let loaded = m
            .status
            .as_ref()
            .and_then(|s| s.get("value"))
            .and_then(|v| v.as_str())
            .map(|v| v == "loaded")
            .unwrap_or(false);
        if !loaded {
            continue;
        }
        match api::post_model_unload(client, &m.id).await {
            Ok(_) => notes.push(format!("已卸载 {}", m.id)),
            // 卸载失败不能直接放弃：可能这个模型本来就没占显存。
            // 继续尝试加载目标，把失败信息带回给用户判断。
            Err(e) => notes.push(format!("卸载 {} 失败：{}", m.id, e)),
        }
    }

    // 4) 加载目标
    api::post_model_load(client, &target).await?;
    notes.push(format!("已加载 {target}"));

    Ok(notes.join("；"))
}


/// 写配置文件（原子写：tmp → fsync → rename）
#[tauri::command]
async fn save_config(cfg: config::BasaltConfig) -> Result<(), String> {
    config::save(&cfg)
}

/// 启动 basalt 服务（幂等：已在跑直接返回 Ok）
#[tauri::command]
async fn start_service(svc: State<'_, ServiceManager>) -> Result<(), String> {
    svc.start_service().await
}

/// 停止 basalt 服务（连进程树一起杀）
#[tauri::command]
async fn stop_service(svc: State<'_, ServiceManager>) -> Result<(), String> {
    svc.stop_service().await
}

/// 重启 basalt 服务（改配置后必须走这个才生效）
#[tauri::command]
async fn restart_service(svc: State<'_, ServiceManager>) -> Result<(), String> {
    svc.restart_service().await
}

/// 服务进程是否存活
#[tauri::command]
async fn service_alive(svc: State<'_, ServiceManager>) -> Result<bool, String> {
    svc.service_alive().await
}

/// 让 basalt 加载模型（服务已在跑但模型卸载了的情况）
#[tauri::command]
async fn load_model(state: State<'_, AppState>) -> Result<String, String> {
    api::post_load(&state.http).await
}

/// 卸载模型释放显存
#[tauri::command]
async fn unload_model(state: State<'_, AppState>) -> Result<String, String> {
    api::post_unload(&state.http).await
}

/// 用系统浏览器打开 basalt 自带聊天界面
#[tauri::command]
async fn open_web_ui() -> Result<(), String> {
    tray::open_url("http://127.0.0.1:8081/").map_err(|e| format!("打开浏览器失败：{e}"))
}

/// 用系统浏览器打开 basalt 自带请求监控页
#[tauri::command]
async fn open_monitor() -> Result<(), String> {
    tray::open_url("http://127.0.0.1:8081/api-monitor").map_err(|e| format!("打开浏览器失败：{e}"))
}

/// 完全退出：先停掉由本程序拉起的服务进程，再退出应用。
///
/// 注意：只停"自己启动的"进程。如果 basalt 是用户手动开的，ServiceManager 里没有句柄，
/// stop_service 会是空操作，不会误杀。
#[tauri::command]
async fn quit_app(app: AppHandle, svc: State<'_, ServiceManager>) -> Result<(), String> {
    let _ = svc.stop_service().await;
    app.exit(0);
    Ok(())
}

// ═══════════════════════════════════════════════════════════════
//  后台状态轮询
// ═══════════════════════════════════════════════════════════════

/// 每 2 秒拉一次 /v1/status：
/// - 更新 AppState 里的快照缓存（供后续复用）
/// - 给前端发 status-tick 事件（渲染指标卡）
/// - 给前端发 service-state 事件（切换状态胶囊）
/// - 刷新托盘图标颜色与悬停文字
///
/// 为什么用轮询而不是纯 SSE：basalt 的 /api/state/stream 有 8 个并发客户端上限，
/// 托盘应用是常驻的，轮询更可控；2 秒一次对本地进程开销可以忽略。
fn spawn_poller(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        eprintln!("[poller] 轮询任务已启动");
        let mut last_error: Option<String> = None;
        let mut ticks: u64 = 0;
        // 日志增量游标：只把 id 比它大的推给前端，避免每 2 秒重刷一遍全量。
        // 0 表示还没初始化过，首轮会灌入最近一批作为初始内容。
        let mut last_log_id: u64 = 0;

        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            ticks += 1;
            if ticks <= 3 {
                eprintln!("[poller] tick #{ticks}");
            }

            let state = match app.try_state::<AppState>() {
                Some(s) => s,
                None => {
                    eprintln!("[poller] AppState 拿不到！");
                    continue;
                }
            };
            let http = state.http.clone();

            match api::get_status(&http).await {
                Ok(snap) => {
                    last_error = None;

                    let loading = snap.loading;
                    let loaded = snap.loaded;
                    let percent = snap.percent;
                    let tray_view = TrayState::from(Some(&snap));

                    // 缓存 + 推前端
                    state.set_snapshot(snap.clone()).await;
                    let _ = app.emit("status-tick", &snap);

                    // ── 服务端日志（历史 + 增量）──────────────────────────
                    // 这一路不依赖「服务是谁启动的」：只要 HTTP 通就能读到，
                    // 所以用 start_basalt.bat 手动起的服务同样有日志可看。
                    // 子进程 stdout 那一路只对本程序拉起的服务有效，两路互补。
                    if let Ok(logs) = api::get_logs(&http).await {
                        // ★ 服务重启后日志 id 会从头计数。发现 last 比游标小，
                        // 说明服务是重开的，必须重置游标重新灌一遍。
                        // 不处理的话新日志 id 全都小于旧游标，被 "id > last_log_id"
                        // 过滤干净，日志区就再也不更新了 —— 表面看像界面卡死。
                        let restarted = last_log_id != 0 && logs.last < last_log_id;

                        if last_log_id == 0 || restarted {
                            // 首轮 / 服务重开：灌最近 60 条作为初始内容
                            let start = logs.lines.len().saturating_sub(60);
                            let init = &logs.lines[start..];
                            if !init.is_empty() {
                                let _ = app.emit(
                                    "log-batch",
                                    json!({ "lines": init, "reset": true }),
                                );
                            }
                            last_log_id = logs.last;
                        } else {
                            let fresh: Vec<_> = logs
                                .lines
                                .iter()
                                .filter(|l| l.id > last_log_id)
                                .cloned()
                                .collect();
                            if !fresh.is_empty() {
                                if let Some(max) = fresh.iter().map(|l| l.id).max() {
                                    last_log_id = max;
                                }
                                let _ =
                                    app.emit("log-batch", json!({ "lines": fresh, "reset": false }));
                            }
                        }
                    }
                    let _ = app.emit(
                        "service-state",
                        json!({ "running": true, "loading": loading, "percent": percent }),
                    );

                    // 刷新托盘
                    let status = if loading {
                        ServiceStatus::Loading
                    } else if loaded {
                        ServiceStatus::Running
                    } else {
                        ServiceStatus::Error
                    };
                    let detail = format!(
                        "{} · 显存 {:.1}/{:.1}GB · 内存 {:.1}/{:.1}GB · {}K ctx",
                        tray_view.model,
                        tray_view.gpu_used_mib / 1024.0,
                        tray_view.gpu_total_mib / 1024.0,
                        tray_view.ram_used_gib,
                        tray_view.ram_total_gib,
                        tray_view.ctx_native / 1024
                    );
                    update_tray(&app, status, &detail, true);
                }
                Err(e) => {
                    // 只在错误变化时打日志，避免每 2 秒刷屏
                    let just_lost = last_error.is_none();
                    if last_error.as_deref() != Some(e.as_str()) {
                        eprintln!("[poller] {e}");
                        last_error = Some(e);
                    }

                    // 直接置空快照（state.rs 只提供了 set_snapshot）
                    *state.snapshot.lock().await = None;

                    // ★ 必须推一个 null tick。
                    // 前端只在收到 status-tick 时才重绘指标，不推的话显存/GPU/内存/运行时长
                    // 会一直停在服务挂掉前最后一秒的数字 —— 用户会以为进程没退干净、
                    // 显存没释放，而实际上早就释放了。留着旧值比显示横杠更误导人。
                    let _ = app.emit("status-tick", serde_json::Value::Null);

                    // 刚断开的那一刻往日志区插一条本地提示。
                    // 服务端日志到此为止不会有新行了，不解释一下用户会以为界面卡死。
                    // 只插一次：靠 just_lost 判断，避免每 2 秒刷一条。
                    if just_lost {
                        let _ = app.emit(
                            "log-line",
                            "── 连接断开：服务已停止，上方为断开前的最后日志 ──",
                        );
                    }

                    let _ = app.emit(
                        "service-state",
                        json!({ "running": false, "loading": false, "percent": null }),
                    );
                    update_tray(&app, ServiceStatus::Stopped, "已停止", false);
                }
            }
        }
    });
}

/// 统一的托盘刷新入口（拿锁失败时静默跳过，绝不让 UI 因锁竞争卡住）
fn update_tray(app: &AppHandle, status: ServiceStatus, detail: &str, running: bool) {
    if let Some(holder) = app.try_state::<TrayHolder>() {
        if let Ok(guard) = holder.0.lock() {
            if let Some(h) = guard.as_ref() {
                tray::update_tray(h, status, detail);
                tray::sync_menu_state(h, running);
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════
//  入口
// ═══════════════════════════════════════════════════════════════

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();

            service::dbg_log("=== Manager 启动 ===");

            // 1) 服务进程管理器（持有 basalt 子进程句柄）
            app.manage(ServiceManager::new(handle.clone()));

            // 2) 应用共享状态（快照缓存 + HTTP 客户端）
            app.manage(AppState::new());

            // 3) 托盘图标与菜单
            let handles = tray::build_tray(&handle)?;
            app.manage(TrayHolder(Mutex::new(Some(handles))));

            // 4) 托盘菜单 → 业务动作的桥接
            //
            // tray.rs 只负责把点击转成事件，真正干活在这里，避免 tray 反向依赖 service 层。
            let h1 = handle.clone();
            handle.listen("tray-start", move |_| {
                let h = h1.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(svc) = h.try_state::<ServiceManager>() {
                        if let Err(e) = svc.start_service().await {
                            eprintln!("[tray] 启动失败：{e}");
                        }
                    }
                });
            });

            let h2 = handle.clone();
            handle.listen("tray-stop", move |_| {
                let h = h2.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(svc) = h.try_state::<ServiceManager>() {
                        if let Err(e) = svc.stop_service().await {
                            eprintln!("[tray] 停止失败：{e}");
                        }
                    }
                });
            });

            let h3 = handle.clone();
            handle.listen("tray-quit", move |_| {
                let h = h3.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(svc) = h.try_state::<ServiceManager>() {
                        let _ = svc.stop_service().await;
                    }
                    h.exit(0);
                });
            });

            // 5) 状态轮询
            spawn_poller(handle);

            Ok(())
        })
        .on_window_event(|window, event| {
            // 点 X 只收进托盘，不退出 —— 托盘常驻程序的标准行为
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            get_slots,
            get_config,
            save_config,
            get_settings,
            save_settings,
            list_models,
            switch_model,
            start_service,
            stop_service,
            restart_service,
            service_alive,
            load_model,
            unload_model,
            open_web_ui,
            open_monitor,
            quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("Basalt Manager 启动失败");
}
