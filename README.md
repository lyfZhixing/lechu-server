# 乐触助手（lechu-server）

「乐触」鸿蒙蓝牙触控板的轻量 Windows 伴侣工具，使用纯 Rust + Win32 API 编写，单文件绿色免安装。

## 功能特性

- **纯蓝牙通信（无需 Wi-Fi）**：通过经典蓝牙 SPP（RFCOMM）与「乐触」手机端直连，与蓝牙 HID 触控板无缝共存。
- **中文语音秒上屏**：接收手机端离线语音识别结果，默认通过 Win32 `SendInput(KEYEVENTF_UNICODE)` 直接注入当前焦点输入框，**无视电脑当前输入法中英文状态、不污染剪贴板**。
- **双模式切换**：托盘右键菜单支持切换「直接上屏模式（Unicode）」与「剪贴板粘贴模式（Ctrl+V，自动备份恢复剪贴板）」，并支持一键开机自启。
- **可扩展协议**：采用行分隔 JSON（NDJSON）协议，便于后续扩展剪贴板同步、快捷键宏、跨端指令等玩法。

## 使用方法

1. 在 [Releases](https://github.com/lyfZhixing/lechu-server/releases)（或 [Gitee Releases](https://gitee.com/lyfZhixing/lechu-server/releases)）下载 `lechu-server.exe`。
2. 双击运行，右下角任务栏托盘出现蓝色图标即表示蓝牙服务已就绪。
3. 手机端「乐触」通过蓝牙连接本电脑后，进入全屏触控板，**双指长按屏幕 0.5 秒**即可说话，松手自动将识别文本输入到电脑当前光标处。

## 通信协议（v1）

- 蓝牙 Service UUID：`7b8f9c20-4d3e-4a1b-9e6f-2c5d8a1f3b40`（RFCOMM）
- 分帧：每条消息为一行 UTF-8 JSON，以 `\n` 结尾。

```json
{"v":1,"type":"hello","id":1,"payload":{"client":"oh-touch","version":"1.0.0"}}
{"v":1,"type":"text","id":2,"payload":{"text":"你好，乐触！","mode":"auto"}}
{"v":1,"type":"clipboard_set","id":3,"payload":{"text":"写入剪贴板"}}
{"v":1,"type":"ping","id":4,"payload":{}}
```

## 本地编译

```bash
cargo build --release
```

产物位于 `target/release/lechu-server.exe`。
