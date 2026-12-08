# Basalt Manager

给本地 **Basalt** 推理引擎套的桌面壳。常驻托盘，一眼看清显存/GPU/内存/并发，点两下就能启停服务。

不用再开浏览器盯 `localhost:8081` 了。

9 个指标卡片、生成速度实测、多模型一键切换，全在托盘里。

![Basalt Manager 主界面](docs/screenshots/dashboard.png)

---

## 它解决什么问题

Basalt 是个跑在本地的高性能推理引擎（OpenAI 兼容 API）。日常用它的人通常是这样：

- 开个浏览器标签页看 `/v1/status` 的 JSON
- 想停服务得去任务管理器找进程
- 服务挂了不知道，直到发请求才报错
- 显存占着多少、还剩多少，心里没数

这个应用把这些收进一个托盘窗口：状态一眼可见，启停一键完成，异常有反馈。

## 功能

| 功能 | 说明 |
|---|---|
| **实时监控** | 显存 / GPU 利用率 / 温度 / 功耗 / 系统内存 / 上下文 / 并发槽位 / **生成速度** / 缓存命中 / 首字延迟，2 秒刷新 |
| **一键启停** | 启动、停止、重启。**外部手动启动的 basalt 也能停**（按端口反查进程树） |
| **模型装卸** | 不退出服务就能把模型从显存里卸掉/装回来 |
| **服务日志** | 实时抓 basalt 日志，按级别着色 |
| **切换模型** | 一键在已配置的多个模型间切换。会先卸载当前模型再加载目标，切换前二次确认 |
| **配置编辑** | 改上下文长度、KV 精度、并发槽位、显存预留，原子写入不损坏文件 |
| **托盘常驻** | 点 X 收进托盘不退出；托盘图标颜色随状态变化（绿=运行 / 琥珀=加载 / 红=异常 / 灰=停止） |
| **快速入口** | 一键打开 basalt 自带的聊天界面和请求监控页 |

### 切换模型

![切换模型弹窗](docs/screenshots/switch-model.png)

basalt 的 `/models/load` 不支持热替换，所以切换是「先卸载再加载」。弹窗底部会明确警告：正在进行的请求会被中断，加载 30GB 级模型期间服务不可用 20–50 秒。

## 环境要求

- **Windows 10 / 11**（Windows 原生，其他平台未测试）
- **Basalt 0.7.x** 已解压到本地，包含 `runtime/` 目录
- **WebView2 Runtime**（Win11 自带；Win10 可能需[单独安装](https://developer.microsoft.com/microsoft-edge/webview2/)）

> 不需要装 Rust 或 Node。直接下 exe 就能用。

## 安装

1. 从 [Releases](../../releases) 下载 `Basalt.Manager.exe`
2. 放到任意目录（建议不要放在 `Program Files`，那样无法自动更新）
3. 双击运行

## 首次使用：告诉它 basalt 在哪

程序**不会假设你的 basalt 装在哪**。第一次打开时它会自动探测几个常见位置（`C:\basalt`、`D:\basalt`、`%USERPROFILE%\basalt` 等）。

如果探测到了，设置页会显示 `已找到：C:\basalt\...\bin\basalt.exe`，直接就能用。

**探测不到**就手动填：

1. 打开「设置」页
2. 在 **basalt 安装目录** 填 basalt 的根目录 —— 就是**含有 `basalt_config.json` 的那个文件夹**
3. 点「保存安装位置」

`basalt.exe` 的路径通常不用填，程序会在安装目录下自动找（支持 `<dir>\bin\basalt.exe` 和 `<dir>\<版本号>\bin\basalt.exe` 两种结构）。

配置存在 `%APPDATA%\basalt-manager\settings.json`，换电脑时复制这个文件即可。

## 常见问题

**启动报「找不到 CUDA 13 runtime 目录」**

basalt 0.7 需要 `cublas64_13.dll` / `cudart64_13.dll` 等。官方发布包自带 `runtime/` 目录，正常情况下不用管。如果你的包被裁剪过，在设置里「CUDA runtime 目录」手动指定。

**点了停止，服务还在**

说明端口被别的程序占着。点停止后看程序目录下的 `manager.log` —— 它会记录端口反查结果和实际杀了哪个 PID。

**界面显示「已停止」但服务明明在跑**

程序按 `127.0.0.1:8081` 判断。如果你的 basalt 改了端口，当前版本还不支持（见下方）。

**切换模型里看不到我想切的模型**

模型的来源是 `basalt_config.json` 的 `models` 数组，不是 `models/` 目录。要切到某个 `.basalt` 包，先在配置里给它加一条：

```json
"models": [
  { "model": "models/Qwen4-35B-A3B-NVFP4.basalt", "gpu": "0", "max-context": 262144, "kv": "int8" },
  { "model": "models/另一个模型.basalt",      "gpu": "0", "max-context": 131072, "kv": "int8" }
]
```

改完重启一次服务，再打开切换弹窗就能看到了。

**托盘图标看不到**

Windows 默认把新图标折叠进「^」里。拖到任务栏可见区域，或设置里开启始终显示。

## 已知限制

- 端口固定 `8081`，暂不支持修改
- 只做了 Windows，macOS/Linux 未适配（代码里有 `#[cfg(windows)]` 分支，理论上可移植）
- 托盘右键菜单需手动点击验证，未做自动化测试覆盖
- 日志区最多保留 200 行（滚动缓冲，不清服务端数据）
- 切换模型走「先卸载再加载」，30GB 级模型切换期间服务不可用约 20–50 秒（basalt 没有热替换）
- 切换模型只能选 **已写进 `basalt_config.json` 的 models 数组** 里的模型；光把 `.basalt` 文件丢进 `models/` 目录不会出现在列表里

## 它监控的是什么

![basalt 自带 WebUI](docs/screenshots/basalt-webui.png)

上图是 **basalt 自带的 WebUI**（浏览器访问 `:8081`），不是本项目的界面。

本工具做的事是：把这个 WebUI 里的关键信息收进一个常驻托盘窗口，再加一键启停/切换模型/配置编辑——不用为了看一眼速度专门开浏览器。

两者不冲突，可以同时开。

## 技术栈

Tauri 2 + Rust + 原生 HTML/CSS/JS，无前端框架。安装包约 9 MB，内存占用约 25 MB。

## 开发

```bash
npm install
npm run tauri dev      # 开发模式
npm run tauri build    # 打包
```

```bash
cd src-tauri
cargo check            # 快速语法检查
```

调试时程序会把诊断信息写到 exe 同目录的 `manager.log`（release 版没有控制台，这是唯一能看到内部状态的途径）。

## License

[MIT](LICENSE)

---

**免责声明**：本项目是 Basalt 的第三方配套工具，与 Basalt 官方无关。使用时请遵守 Basalt 自身的许可条款。
