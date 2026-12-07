//! 托盘图标与右键菜单
//!
//! 设计要点：
//! - 托盘图标用 4 张预渲染 PNG 切换（绿=运行中 / 琥珀=加载中 / 红=异常 / 灰=已停止），
//!   而不是动态绘制 —— Windows 托盘对像素尺寸敏感，预渲染能保证各 DPI 下都清晰。
//! - 菜单项里的"启动/停止"是同一个槽位按状态互斥显示，用户不需要记两个按钮。
//! - "完全退出"必须单独存在：Windows 用户对托盘程序的预期是点 X 只是收起，
//!   真要退出必须有一个明确的入口，否则只能去任务管理器杀进程。

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};

/// 服务状态 —— 决定托盘图标颜色
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    /// 服务在跑且模型已加载
    Running,
    /// 服务在跑但模型还在加载
    Loading,
    /// 进程在但接口不通，或模型加载失败
    Error,
    /// 没在跑
    Stopped,
}

impl ServiceStatus {
    fn icon_bytes(self) -> &'static [u8] {
        match self {
            ServiceStatus::Running => include_bytes!("../icons/tray-green.png"),
            ServiceStatus::Loading => include_bytes!("../icons/tray-amber.png"),
            ServiceStatus::Error => include_bytes!("../icons/tray-red.png"),
            ServiceStatus::Stopped => include_bytes!("../icons/tray-gray.png"),
        }
    }

    fn tooltip(self, detail: &str) -> String {
        let head = match self {
            ServiceStatus::Running => "Basalt · 运行中",
            ServiceStatus::Loading => "Basalt · 加载中",
            ServiceStatus::Error => "Basalt · 异常",
            ServiceStatus::Stopped => "Basalt · 已停止",
        };
        if detail.is_empty() {
            head.to_string()
        } else {
            format!("{head} | {detail}")
        }
    }
}

/// 菜单项句柄集合 —— 需要在状态变化时改文字（启动↔停止）
pub struct TrayHandles {
    pub tray: TrayIcon<tauri::Wry>,
    pub start_item: MenuItem<tauri::Wry>,
    pub stop_item: MenuItem<tauri::Wry>,
}

/// 构建托盘。返回句柄以便后续更新图标/菜单。
pub fn build_tray(app: &AppHandle) -> tauri::Result<TrayHandles> {
    // ——— 菜单项 ———
    let open_panel = MenuItem::with_id(app, "open_panel", "打开管理面板", true, None::<&str>)?;
    let open_chat = MenuItem::with_id(app, "open_chat", "打开聊天 (Web UI)", true, None::<&str>)?;
    let open_monitor = MenuItem::with_id(app, "open_monitor", "打开请求监控", true, None::<&str>)?;
    let start_item = MenuItem::with_id(app, "start_service", "启动服务", true, None::<&str>)?;
    let stop_item = MenuItem::with_id(app, "stop_service", "停止服务", false, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "完全退出", true, None::<&str>)?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;

    let menu = Menu::with_items(
        app,
        &[
            &open_panel,
            &sep1,
            &open_chat,
            &open_monitor,
            &sep2,
            &start_item,
            &stop_item,
            &sep3,
            &quit_item,
        ],
    )?;

    // ——— 图标（初始为灰色：未启动）———
    let icon = tauri::image::Image::from_bytes(ServiceStatus::Stopped.icon_bytes())?;

    let tray = TrayIconBuilder::with_id("basalt-tray")
        .icon(icon)
        .tooltip(ServiceStatus::Stopped.tooltip(""))
        .menu(&menu)
        // 左键点击只显示窗口，不弹菜单（右键才弹菜单，符合 Windows 习惯）
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| {
            // 必须转成 owned String：event 在闭包返回后立即销毁，
            // 若只借用 &str 再 move 进异步任务，引用会悬空（E0597）
            let id = event.id().as_ref().to_string();
            let app = app.clone();
            // 菜单回调是同步的，这里用 tauri 的异步运行时派发，避免阻塞 UI 线程
            tauri::async_runtime::spawn(async move {
                handle_menu(&app, &id).await;
            });
        })
        .on_tray_icon_event(|tray, event| {
            // 双击托盘 = 显示/隐藏主窗口
            if let TrayIconEvent::DoubleClick { .. } = event {
                toggle_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(TrayHandles { tray, start_item, stop_item })
}

/// 菜单点击分发。
///
/// 注意：这里刻意把"启动/停止"的按钮态切换放在调用方（service 层）完成之后，
/// 而不是点击后立刻翻转 —— 否则启动失败时菜单会显示错误的文字。
async fn handle_menu(app: &AppHandle, id: &str) {
    match id {
        "open_panel" => show_window(app),
        "open_chat" | "open_monitor" => {
            let url = if id == "open_chat" {
                "http://127.0.0.1:8081/"
            } else {
                "http://127.0.0.1:8081/api-monitor"
            };
            let _ = open_url(url);
        }
        "start_service" => {
            let _ = app.emit_simple("tray-start");
        }
        "stop_service" => {
            let _ = app.emit_simple("tray-stop");
        }
        "quit" => {
            let _ = app.emit_simple("tray-quit");
        }
        _ => {}
    }
}

/// 用小工具把事件 emit 出去，让真正干活的地方（lib.rs 里注册的处理器）去调 service 层。
/// 这样 tray.rs 不需要知道 service 层的任何细节，也不会和子代理写的模块产生循环依赖。
trait EmitSimple {
    fn emit_simple(&self, name: &str) -> tauri::Result<()>;
}

impl EmitSimple for AppHandle {
    fn emit_simple(&self, name: &str) -> tauri::Result<()> {
        use tauri::Emitter;
        self.emit(name, ())
    }
}

/// 显示并聚焦主窗口
pub fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 显示/隐藏切换（托盘双击）
pub fn toggle_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        match w.is_visible() {
            Ok(true) => {
                let _ = w.hide();
            }
            _ => {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }
    }
}

/// 更新托盘图标与提示文字
pub fn update_tray(handles: &TrayHandles, status: ServiceStatus, detail: &str) {
    if let Ok(icon) = tauri::image::Image::from_bytes(status.icon_bytes()) {
        let _ = handles.tray.set_icon(Some(icon));
    }
    let _ = handles.tray.set_tooltip(Some(status.tooltip(detail)));
}

/// 同步"启动/停止"菜单项的可用状态
pub fn sync_menu_state(handles: &TrayHandles, running: bool) {
    // 运行中：启动项置灰、停止项可用；反之亦然
    let _ = handles.start_item.set_enabled(!running);
    let _ = handles.stop_item.set_enabled(running);
}

/// 用系统默认浏览器打开 URL（Windows 用 cmd /c start，避免引入额外 crate）
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
    }
    Ok(())
}
