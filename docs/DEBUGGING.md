# 踩坑记录

都是实际调试出来的，不是猜的。按"现象 → 原因 → 怎么修"记。

---

## 1. 界面能显示，但状态胶囊一直「已停止」、右上角「连接中…」

**现象**：数据全部正常（模型名、显存、GPU 都对），但状态胶囊和连接指示不动。

**原因**：Tauri 2 有两套互相独立的权限路径，缺一样就会"半哑"：

| 缺少的东西 | 后果 |
|---|---|
| `tauri.conf.json` → `app.withGlobalTauri: true` | 前端 `window.__TAURI__` 是 `undefined`，**所有 invoke 和事件监听全失效** |
| `src-tauri/capabilities/default.json` | 自定义 command 仍可调用（默认放行），但 **core plugin 的 `event.listen` 被静默拒绝** |

只缺第二个时最迷惑：`invoke("get_status")` 成功拿到数据，`event.listen("status-tick")` 却什么都没收到。

**修**：

```json
// tauri.conf.json
{ "app": { "withGlobalTauri": true } }
```

```json
// src-tauri/capabilities/default.json
{
  "identifier": "default",
  "windows": ["main"],
  "permissions": [
    "core:default",
    "core:event:allow-listen",
    "core:event:allow-unlisten",
    "core:event:allow-emit",
    "core:window:allow-show",
    "core:window:allow-hide",
    "core:window:allow-close",
    "core:window:allow-minimize",
    "core:window:allow-set-focus"
  ]
}
```

---

## 2. 「停止服务」报错说端口上没有 basalt

**现象**：服务明明在跑，`/health` 也正常，但点停止提示"端口 8081 上没有正在运行的 basalt 服务"。

**原因**：**监听端口的不是 `basalt.exe`**。

basalt 的进程结构（实测，层数还会变）：

```
python.exe        ← 真正 LISTENING 8081（跑 serve/server.py）
  └ python.exe
    └ basalt.exe  ← 启动器
      └ cmd.exe   ← 启动脚本（有时已退出，链就短一层）
```

用 `tasklist` 按进程名找 `basalt`，会**跳过真正监听端口那个 python.exe**。

**修**：按端口拿 PID，然后**递归向上追父进程**，链里第一个名字含 `basalt` 的就是要杀的顶层进程。

两个要点：
- **不能按固定层数写死**（实测遇到过 3 层和 4 层），必须一路追到根
- 追完整条链都没有 basalt，说明端口被别的程序占着，**必须拒绝动手**（绝不误杀）

实现见 `src-tauri/src/service.rs` 的 `find_basalt_service_pid` / `process_chain`。

---

## 3. 用 PowerShell 查进程链，拿回来永远是空

**现象**：同样的脚本在终端里手动跑正常，在 Rust 里 `Command::new("powershell").args(["-Command", script])` 拿回来的 stdout 是空的。

**原因**：Rust 的 `Command::arg` 在 Windows 上按 MSVC 规则给参数加引号/转义。脚本内部的 `\"...\"` 会被这层转义**吃掉一层**，PowerShell 收到的是坏表达式，直接静默失败。

**修**：**写临时 `.ps1` 文件，用 `-File` 调用**，绕开整条命令行转义链。

```rust
let script_path = std::env::temp_dir().join("probe.ps1");
std::fs::write(&script_path, script)?;
Command::new("powershell")
    .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
    .arg(&script_path)
```

另外：新版 Windows 已经**移除 `wmic`**，查父进程只能走 `Get-CimInstance Win32_Process`。

---

## 4. release 版看不到任何日志，`eprintln!` 全丢

**原因**：`windows_subsystem = "windows"` 的 GUI 程序**没有 stderr**。从快捷方式启动时，重定向也接不到东西。

**修**：关键路径写文件。`service.rs` 里的 `dbg_log()` 输出到 exe 同目录的 `manager.log`。

一个额外的坑：**必须用绝对路径**。写 `Path::new("manager.log")` 依赖进程的当前工作目录，从快捷方式启动时 cwd 可能是 `C:\Windows\System32`（不可写），写入静默失败 —— 会误以为"这个函数根本没被调用"。

---

## 5. 服务停了，但界面上的显存还显示 26 GB

**现象**：点停止，进程确实杀了，但显存/GPU/内存/运行时长全部冻结在最后的值。

**原因**：轮询（2 秒一次 `GET /v1/status`）失败时，后端只清了内部快照、只发了 `service-state`，**没发 `status-tick`**。而前端所有数字都只在 `status-tick` 里重绘。

**修**：两端配合。

- 后端失败分支 emit `status-tick` 带 `null`
- 前端 `renderStatus(null)` 不能直接 `return`，要调 `clearMetrics()` 把所有指标刷成 `—`

**通则**：**轮询失败时必须主动推"无效"事件**。只更新成功路径 = 失败时界面永远停在最后一次成功的样子。留着旧数字比显示横杠更误导人。

---

## 6. 服务重启后日志区再也不更新

**现象**：停止再启动，日志停在旧内容不动了。

**原因**：日志增量同步用 `last_log_id` 做游标，只取 `id > last_log_id` 的新行。而服务重启后 basalt 的日志 **id 从头计数**（比如 712 → 5），游标还停在 712，新日志全被过滤干净。

**修**：每轮比对，发现 id 回退就判定服务重开，重置游标并重新灌一批。

**通则**：任何"只处理新 id"的增量游标，都必须能识别对端重启（序列回退 / epoch 变化），否则一次重启就让增量同步永久失效。

---

## 7. 配置保存后凭空多出一个字段

**现象**：原 `basalt_config.json` 里没有 `max-running`，点一下「保存配置」就多出 `"max-running": 64`。

**原因**：前端读取时 `get("max-running", 64)` 给了兜底值，保存时又**无条件写回**。用户什么都没改，配置却被改了。

**修**：三处配合。

1. 读取时字段不存在就**留空**，不兜底
2. 校验放行可选字段的空值
3. 保存时有值才写，**留空则从配置里删掉该键**（用户才能真正"取消限制"）

**通则**：**表单读取给兜底值 + 保存无条件写回 = 隐形改配置**。凡是服务端允许缺省的字段，UI 都必须能表达"未设置"。

---

## 8. DPI 缩放导致截图和点击坐标全错

**现象**：`GetWindowRect` 报 `995x757`，实际窗口是 `1492x1136`。

**原因**：进程不是 DPI-aware，拿到的是逻辑像素；150% 缩放下物理像素 = 逻辑 ÷ 1.5。

**修**：截图脚本开头调用 `SetProcessDPIAware()`。注意这会让 `GetWindowRect` 返回**物理像素**，而 `MoveWindow` 仍然吃**逻辑像素**，两者要分别换算。

---

## 9. PowerShell 脚本里不能有中文注释

**现象**：`.ps1` 里写了中文注释，报 `ParserError: UnexpectedToken`。

**原因**：PowerShell 5.1 按系统 ANSI 代码页读脚本。UTF-8 无 BOM 的中文注释会被读坏，把后面的代码结构也带崩。

**修**：脚本正文**纯 ASCII**（只有输出字符串用中文没问题 —— 那是运行时数据，不是解析时的源码）。

---

## 10. 自动化测试 click 不生效

**现象**：用 `SetCursorPos` + `mouse_event` 或底层 `SendInput` 点击按钮，坐标对、窗口在前台、返回值正常，但**界面毫无反应**。

**原因**：WebView2 不响应这种模拟输入。

**修**：用 **UI Automation** 的 `InvokePattern`。

```powershell
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
$cond = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'btnStop')
$btn = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
$btn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
```

配套经验：
- Tauri WebView2 的 DOM 元素对 UIA **完全可见**，用 `AutomationId`（即 HTML 的 `id`）定位最稳
- 设置页是 `TabItem`，用 `SelectionItemPattern.Select()` 切换
- **切到设置页后，状态页的按钮会从 UIA 树里消失**，测试顺序要注意
- 新窗口刚启动时 UIA 树有几秒延迟，`FindFirst` 返回 null 要重试，别直接判失败
