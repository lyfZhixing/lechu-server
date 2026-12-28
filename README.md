# 乐触助手（lechu-server）

「乐触」鸿蒙蓝牙触控板的轻量 Windows 伴侣工具，使用纯 Rust + Win32 API 编写，单文件绿色免安装（~291 KB）。

## 功能特性

- **纯蓝牙双向通信（无需 Wi-Fi）**：通过经典蓝牙 SPP（RFCOMM）与「乐触」手机端直连，与蓝牙 HID 触控板无缝共存。
- **中文语音秒上屏**：接收手机端离线语音识别结果，默认通过 Win32 `SendInput(KEYEVENTF_UNICODE)` 直接注入当前焦点输入框，**无视电脑当前输入法中英文状态、不污染剪贴板**；也支持剪贴板 `Ctrl+V` 模式（自动备份恢复原剪贴板）。
- **双向剪贴板同步**：电脑 `Ctrl+C` 复制的文本自动同步到手机剪贴板，手机端也可一键将剪贴板内容推送到电脑（内置防回环去重）。
- **前台软件感知自动切手势**：实时感知电脑当前前台软件进程，自动通知手机触控板切换对应场景手势（演讲 / 影音 / 音乐模式）。
- **原生设置面板与托盘菜单**：双击托盘图标打开设置面板，支持一键**以管理员身份重启**（解决在管理员权限窗口输入被 UIPI 拦截的问题）、**检查更新**（直连 Gitee/GitHub Releases）与开机自启动，并为后续自定义软件映射预留了扩展空间。

## 使用方法

1. 在 [Gitee Releases](https://gitee.com/lyfZhixing/lechu-server/releases) 或 [GitHub Releases](https://github.com/lyfZhixing/lechu-server/releases) 下载 `lechu-server.exe`。
2. 双击运行，右下角托盘出现蓝底触控板图标即表示服务已就绪；**双击图标**打开设置面板，**右键图标**快捷切换功能。
3. 手机端「乐触」连接电脑蓝牙后，即可使用双指长按语音输入、双向剪贴板同步与前台软件感知切手势。

## 通信协议（v1）

- 蓝牙 Service UUID：`7b8f9c20-4d3e-4a1b-9e6f-2c5d8a1f3b40`（RFCOMM）
- 分帧：每条消息为一行 UTF-8 JSON，以 `\n` 结尾。

```json
// 手机 -> 电脑
{"v":1,"type":"hello","id":1,"payload":{"client":"oh-touch","version":"1.0.0"}}
{"v":1,"type":"text","id":2,"payload":{"text":"你好，乐触！","mode":"auto"}}
{"v":1,"type":"clipboard_set","id":3,"payload":{"text":"写入电脑剪贴板"}}

// 电脑 -> 手机
{"v":1,"type":"clipboard_sync","id":0,"ok":true,"payload":{"text":"电脑复制的文本"}}
{"v":1,"type":"active_app","id":0,"ok":true,"payload":{"process":"powerpnt.exe","title":"演示文稿"}}
```

## 本地编译

```bash
cargo build --release
```

产物位于 `target/release/lechu-server.exe`。
