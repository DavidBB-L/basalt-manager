//! service.rs — basalt 子进程的生命周期管理（启动 / 停止 / 重启 / 存活检查）。
//!
//! 所有路径都来自 `crate::settings`（用户设置或自动探测），本文件不含任何
//! 与具体机器相关的硬编码路径。
//!
//! 两个关键点（都来自实测）：
//! 1. CUDA 13 runtime：basalt 0.7 需要 cublas64_13.dll / cublasLt64_13.dll /
//!    cudart64_13.dll。官方发布包自带 `runtime/` 目录，**必须把它前置到
//!    子进程 PATH**，否则 basalt 找不到 DLL 直接秒退（exit 1，无任何输出）。
//! 2. windows_subsystem = "windows" 的 GUI 程序没有控制台，spawn 子进程时若不加
//!    CREATE_NO_WINDOW (0x08000000)，每次启动都会弹一个黑色命令行窗口。

use std::process::Stdio;
use std::time::Duration;

use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

/// CREATE_NO_WINDOW：Windows 创建进程标志，阻止为子进程分配/弹出控制台窗口。
/// GUI 应用（windows_subsystem = "windows"）spawn 控制台程序时必须加这个标志，
/// 否则用户每次启动/重启服务都会看到一个闪动的黑框。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
// 路径不再硬编码：全部由 crate::settings 解析（用户在设置页指定或自动探测）。

/// basalt 服务监听端口。用于「服务不是本程序启动的」情况下反查进程。
const SERVICE_PORT: u16 = 8081;

/// 诊断日志：release 版是 windows_subsystem = "windows"，没有控制台，
/// eprintln 会直接丢掉。排查进程反查这种"看不见的失败"必须落盘。
///
/// 写到程序同目录的 manager.log，只在停止/存活检查时调用，不频繁。
#[allow(dead_code)]
pub(crate) fn dbg_log(msg: &str) {
    use std::io::Write;

    // ★ 必须用绝对路径。相对路径 "manager.log" 依赖进程 cwd，
    // 快捷方式启动时 cwd 可能是 C:\Windows\System32（不可写），
    // 写入静默失败，让人以为"函数没被调用"。
    // 放在 exe 同目录。
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")));
    let path = dir.join("manager.log");

    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{now}] {msg}");
    }
}

/// 按监听端口反查占用进程的 PID（Windows）。
///
/// 为什么需要这个：用户完全可能用 start_basalt.bat 手动起服务。
/// 那时 ServiceManager 里没有子进程句柄，stop_service 拿不到东西可杀。
/// 但用户点「停止服务」的意图很明确 —— 就是要把正在跑的那个停掉。
///
/// 按端口取 LISTENING 状态的 PID。只做解析，不做任何身份判断。
///
/// 身份判断（这个 PID 到底是不是 basalt 的）交给 `find_basalt_service_pid`，
/// 因为监听端口的可能是 python.exe 而非 basalt.exe。
#[cfg(windows)]
fn find_listener_pid_raw(port: u16) -> Option<u32> {
    use std::os::windows::process::CommandExt;

    let out = std::process::Command::new("netstat")
        .args(["-ano", "-p", "TCP"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let needle = format!(":{port}");

    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // 形如：TCP  0.0.0.0:8081  0.0.0.0:0  LISTENING  12345
        if cols.len() < 5 || !cols[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !cols[1].ends_with(&needle) || !cols[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        if let Ok(pid) = cols[4].parse::<u32>() {
            dbg_log(&format!("find_listener_pid_raw: 端口 {port} -> PID {pid}"));
            return Some(pid);
        }
    }
    dbg_log(&format!("find_listener_pid_raw: 端口 {port} 无 LISTENING"));
    None
}

/// 确认某个 PID 的进程名里含 basalt。
#[cfg(windows)]
#[allow(dead_code)] // 保留作人工排查用；主链路已改用 process_chain
fn process_name_is_basalt(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;

    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .to_ascii_lowercase()
            .contains("basalt"),
        Err(_) => false,
    }
}

/// 取某个 PID 到根的完整进程链 [(pid, 进程名), ...]，一次 PowerShell 调用拿全。
///
/// ★ 为什么写临时 .ps1 而不是 `-Command "长脚本"`：
/// Rust 的 `Command::arg` 在 Windows 上按 MSVC 规则给参数加引号/转义，
/// 而脚本内部的 `\"ProcessId=$p\"` 会被这层转义吃掉一层，PowerShell 收到
/// 的表达式是坏的 —— 命令静默失败，stdout 空，看起来就像"端口上没有服务"。
/// 落成文件用 `-File` 调用绕开整条命令行转义链，是唯一稳妥的写法。
///
/// 每项输出 `PID|名称|父PID`，Rust 侧解析。
#[cfg(windows)]
fn process_chain(start_pid: u32) -> Vec<(u32, String)> {
    use std::os::windows::process::CommandExt;

    let script_path = std::env::temp_dir().join("bm_proc_chain.ps1");
    let script = format!(
        "$p = {start_pid}\n\
         for ($i = 0; $i -lt 8; $i++) {{\n\
         \x20 $x = Get-CimInstance Win32_Process -Filter \"ProcessId=$p\" -ErrorAction SilentlyContinue\n\
         \x20 if (-not $x) {{ break }}\n\
         \x20 Write-Output (\"$($x.ProcessId)|$($x.Name)|$($x.ParentProcessId)\")\n\
         \x20 $p = $x.ParentProcessId\n\
         \x20 if ($p -eq 0) {{ break }}\n\
         }}\n"
    );

    if let Err(e) = std::fs::write(&script_path, &script) {
        dbg_log(&format!("process_chain: 写脚本失败 {e}"));
        return Vec::new();
    }

    let out = match std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            dbg_log(&format!("process_chain: 启动 powershell 失败 {e}"));
            return Vec::new();
        }
    };

    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        dbg_log(&format!(
            "process_chain: stdout 空，exit={:?} stderr={}",
            out.status.code(),
            err.chars().take(200).collect::<String>()
        ));
        return Vec::new();
    }

    let mut chain = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.trim().split('|').collect();
        if parts.len() != 3 {
            continue;
        }
        if let Ok(pid) = parts[0].trim().parse::<u32>() {
            chain.push((pid, parts[1].trim().to_ascii_lowercase()));
        }
    }
    dbg_log(&format!(
        "process_chain: {} 层 -> {:?}",
        chain.len(),
        chain
            .iter()
            .map(|(p, n)| format!("{p}:{n}"))
            .collect::<Vec<_>>()
    ));
    chain
}

/// 从端口反查 basalt 服务的**顶层 basalt.exe PID**（用来整棵进程树一起杀）。
///
/// ★ 实测出来的真实进程链（4 层，别想当然）：
/// ```
/// python.exe  ← LISTENING 8081（HTTP 层，跑 serve/server.py）
///   └ python.exe
///     └ basalt.exe  ← 这里才是启动器，杀它的 /T 能连带下面全部
///       └ cmd.exe   ← start_basalt.bat
/// ```
/// 只往上查一层父进程会漏掉 —— 必须一路追到根，遇到 basalt.exe 就停。
///
/// 追完整条链都没有 basalt.exe，说明端口被别的程序占着，返回 None，绝不误杀。
#[cfg(windows)]
fn find_basalt_service_pid(port: u16) -> Option<u32> {
    let listener = match find_listener_pid_raw(port) {
        Some(p) => p,
        None => return None,
    };

    // 一次拿整条链，链里第一个名字含 basalt 的就是要杀的顶层进程。
    // 不再单独调 tasklist 判名字 —— 少一个可能失败的环节。
    for (pid, name) in process_chain(listener) {
        if name.contains("basalt") {
            dbg_log(&format!("find_basalt_service_pid: 命中 basalt PID {pid}"));
            return Some(pid);
        }
    }

    dbg_log("find_basalt_service_pid: 链条里没有 basalt，拒绝动手");
    None
}


/// basalt 进程管理器。放进 AppState（Tauri manage）后全局共享。
///
/// child 用 tokio::sync::Mutex 而不是 std::sync::Mutex：
/// start/stop/restart 都是 async fn，锁的持有跨越 .await 点，
/// 只有 tokio 的异步锁允许在 await 期间持锁而不阻塞执行器线程。
pub struct ServiceManager {
    /// 当前 basalt 子进程句柄。None = 未在运行。
    child: Mutex<Option<Child>>,
    /// Tauri 句柄，用于把子进程输出 emit 成 "log-line" 事件推给前端。
    app_handle: AppHandle,
}

impl ServiceManager {
    pub fn new(app_handle: AppHandle) -> Self {
        Self {
            child: Mutex::new(None),
            app_handle,
        }
    }

    /// 选择 CUDA 13 runtime 目录。
    ///
    /// basalt 0.7 需要 cublas64_13.dll / cudart64_13.dll。官方发布包自带 `runtime/`，
    /// 正常情况下第一条候选就命中。候选顺序：设置里手填的 → `{home}\runtime`
    /// → `{home}\basalt\runtime`。
    ///
    /// 全都不存在时必须**明确报错**：放 basalt 带着错误 PATH 启动，它会 exit 1 且零输出，
    /// 那种"什么都没发生"的失败极难排查，不如在这里说清楚。
    fn cuda_path(paths: &crate::settings::Paths) -> Result<String, String> {
        let override_dir = crate::settings::load().cuda_runtime_dir;
        let candidates = paths.cuda_candidates(&override_dir);

        for c in &candidates {
            if c.is_dir() {
                return Ok(c.display().to_string());
            }
        }

        let tried = candidates
            .iter()
            .map(|c| c.display().to_string())
            .collect::<Vec<_>>()
            .join(" 或 ");
        Err(format!(
            "找不到 CUDA 13 runtime 目录（试过：{tried}）。请确认 basalt 发布包里的 runtime 目录存在，或在「设置」里手动指定。"
        ))
    }

    /// 启动 basalt 子进程。已在运行则直接返回 Ok（幂等，不重复启动）。
    pub async fn start_service(&self) -> Result<(), String> {
        // 幂等检查：已有子进程且还活着就不重复启动。
        {
            let mut guard = self.child.lock().await;
            if let Some(child) = guard.as_mut() {
                // try_wait：Ok(None)=还在跑，Ok(Some(_))=已退出（顺手收尸）。
                match child.try_wait() {
                    Ok(None) => return Ok(()),
                    Ok(Some(_)) => {
                        *guard = None; // 已退出的旧进程，清掉句柄再走下面的启动流程
                    }
                    Err(_) => {
                        *guard = None;
                    }
                }
            }
        }

        // 路径全部运行时解析：用户没配过就自动探测，探测不到给出可操作的中文提示。
        let paths = crate::settings::resolve()?;
        if !paths.exe.is_file() {
            return Err(format!("找不到 basalt.exe：{}", paths.exe.display()));
        }

        // 幂等检查 2：端口已被占用，说明已经有服务在跑（多半是用户手动启动的）。
        //
        // 这时绝不能继续 spawn —— 新的 basalt 会因端口冲突立刻退出，
        // 但 spawn 本身是成功的，用户只会看到界面闪一下又变回停止，
        // 完全猜不到发生了什么。直接给出确定答案更省事。
        #[cfg(windows)]
        if find_basalt_service_pid(SERVICE_PORT).is_some() {
            return Err(format!(
                "端口 {SERVICE_PORT} 已有 basalt 服务在运行（可能是手动启动的），无需重复启动"
            ));
        }

        let cuda_dir = Self::cuda_path(&paths)?;

        // 关键：把 CUDA 13 runtime 前置到子进程 PATH（分号分隔，前置保证优先命中）。
        // 不注入的话 basalt 加载不到 cublas64_13.dll 等，exit 1 且零输出。
        let mut path = std::env::var("PATH").unwrap_or_default();
        path = format!("{};{}", cuda_dir, path);

        let mut cmd = Command::new(&paths.exe);
        cmd.arg("serve")
            .arg("--config")
            .arg("basalt_config.json")
            // basalt_config.json 与 model 的相对路径都相对工作目录（= basalt 安装根目录）解析
            .current_dir(&paths.home)
            .env("PATH", path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 管理器被 drop（应用完全退出）时连带杀掉 basalt，避免留孤儿进程占着显存
            .kill_on_drop(true);

        // GUI 程序 spawn 控制台程序必须加 CREATE_NO_WINDOW，否则弹黑框。
        // tokio::process::Command 在 Windows 上有原生的 creation_flags 方法，直接透传。
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 basalt.exe 失败：{}", e))?;

        // 逐行读取 stdout/stderr，通过 "log-line" 事件推给前端日志面板。
        // 注意：pipe 缓冲区有限，如果 spawn 了子进程却没人读管道，写满后
        // basalt 会阻塞——所以这里必须真的把两个流都读起来（即使前端没监听）。
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(pump_lines(self.app_handle.clone(), BufReader::new(stdout)));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(pump_lines(self.app_handle.clone(), BufReader::new(stderr)));
        }

        *self.child.lock().await = Some(child);
        Ok(())
    }

    /// 停止 basalt：杀整个进程树（taskkill /F /T），最多等 3 秒确认退出。
    /// 没在运行也返回 Ok（幂等）。
    pub async fn stop_service(&self) -> Result<(), String> {
        let mut guard = self.child.lock().await;

        // 情形 B：手里没有子进程句柄。
        //
        // 这几乎一定是用户自己用 start_basalt.bat 起的服务，或者本程序重启后
        // 丢了句柄。旧实现这里直接 `return Ok(())`，用户点了「停止服务」界面
        // 报告成功、服务却照跑 —— 静默失败是最难排查的失败。
        //
        // 现在按监听端口反查真实进程：找到就杀，找不到就如实报错。
        if guard.is_none() {
            drop(guard);
            #[cfg(windows)]
            {
                return match find_basalt_service_pid(SERVICE_PORT) {
                    Some(pid) => {
                        use std::os::windows::process::CommandExt;
                        let _ = std::process::Command::new("taskkill")
                            .args(["/F", "/T", "/PID", &pid.to_string()])
                            .creation_flags(CREATE_NO_WINDOW)
                            .output();
                        Ok(())
                    }
                    None => Err(format!("端口 {SERVICE_PORT} 上没有正在运行的 basalt 服务")),
                };
            }
            #[cfg(not(windows))]
            {
                return Err("当前平台不支持按端口停止外部启动的服务".into());
            }
        }

        // 情形 A：本程序启动的服务，走句柄正常杀。
        let child = match guard.as_mut() {
            Some(c) => c,
            None => return Ok(()), // 上面已拦截，理论上到不了
        };

        // 先尝试 taskkill 杀进程树：basalt 将来可能派生子进程（worker 等），
        // 只杀父进程会留下孤儿。taskkill 失败（比如进程已自行退出）不报错，
        // 后面的 wait 会兜底确认。
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if let Some(pid) = child.id() {
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid.to_string()])
                    .creation_flags(CREATE_NO_WINDOW) // 同样避免弹黑框
                    .output();
            }
        }

        // 等 3 秒确认退出；超时则直接 kill 主进程再收一次尸。
        let waited =
            tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        match waited {
            Ok(Ok(_status)) => { /* 正常退出 */ }
            Ok(Err(e)) => return Err(format!("等待 basalt 退出失败：{}", e)),
            Err(_timeout) => {
                // 3 秒还没退（taskkill 没生效等极端情况），强制 kill。
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }

        *guard = None;
        Ok(())
    }

    /// 重启：先停，等 2 秒（让驱动释放显存 / 端口完全松开），再起。
    pub async fn restart_service(&self) -> Result<(), String> {
        self.stop_service().await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        self.start_service().await
    }

    /// 进程是否存活：try_wait 判断，不阻塞。
    /// 发现已退出时顺手清掉句柄，保持状态干净。
    pub async fn service_alive(&self) -> Result<bool, String> {
        let mut guard = self.child.lock().await;

        // 没句柄 ≠ 没在跑。用户手动启动的服务同样算活着，
        // 否则界面会说「未启动」，而实际 basalt 正跑得好好的。
        if guard.is_none() {
            drop(guard);
            #[cfg(windows)]
            {
                return Ok(find_basalt_service_pid(SERVICE_PORT).is_some());
            }
            #[cfg(not(windows))]
            {
                return Ok(false);
            }
        }

        let child = guard.as_mut().unwrap();
        let exited = match child.try_wait() {
            Ok(None) => false,          // 还在跑
            Ok(Some(_)) => true,        // 已退出
            Err(_) => true,             // 句柄异常，按不存活处理
        };
        if exited {
            *guard = None;
        }
        Ok(!exited)
    }
}

/// 逐行读取一个管道流，每行 emit 一个 "log-line" 事件（载荷 String）。
/// 流关闭（子进程退出）后任务自然结束。
async fn pump_lines<R>(app_handle: AppHandle, mut reader: BufReader<R>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break, // EOF：子进程已关闭该管道
            Ok(_) => {
                // 去掉行尾 \r\n 再推送；emit 失败（前端未打开）忽略即可，
                // 不能因为没人听日志就把读取循环打断。
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if !trimmed.is_empty() {
                    let _ = app_handle.emit("log-line", trimmed);
                }
            }
            Err(_) => break, // 管道出错（通常也是进程没了），停止读取
        }
    }
}