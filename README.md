# Soon Link Pro · 免费开源的 Windows 音频跳线与虚拟调音台

**免费使用，无需订阅或付费激活。** 在 Windows 上连接实体声卡、DAW、虚拟音频设备与应用声音，
通过可视化音频跳线、路由矩阵、音量和静音控制，组织直播、录音与日常监听的声音。

Free, open-source Windows audio patchbay and virtual mixer for ASIO / WASAPI, DAWs and streaming audio routing.

**[免费下载 Windows x64 安装包](https://github.com/akamstsu/Soon-Link-Pro/releases/latest)**
· [历史版本](https://github.com/akamstsu/Soon-Link-Pro/releases)
· [使用说明](WINDOWS_AUDIO.md)
· [Agent 跳线接入](docs/MCP.md)

版权方：挚彬Club；作者：赤松_Akamatsu。

## 可以用来做什么

| 需求 | 用法 |
| --- | --- |
| 直播声音分流 | 将麦克风、游戏、音乐等来源按需接到虚拟录音设备，供 OBS 等直播软件选择 |
| ASIO 声卡与 DAW 跳线 | DAW 使用 `Soon Link Pro ASIO`，连接所选物理声卡通道与虚拟总线 |
| 应用声音单独控制 | 添加应用声音采集，分别控制音量、静音和输出去向 |
| 一路声音送多个目标 | 把同一输入同时接到监听设备与其他输出，保存为场景 |
| 让 Agent 帮忙接线 | 开启本机 MCP，读取通道、预览接线，再批量应用修改 |

如果你使用过 ASIO Link Pro 或 Voicemeeter，可以从这里了解另一种免费音频路由方案。
这里的“虚拟调音台”侧重跳线、混音、音量与静音；当前不内置 EQ、压缩、混响或 VST 插件宿主。
具体声卡、DAW 和直播组合的兼容性仍需在目标环境验证。

## 功能

- 一个 DAW ASIO 入口，前段转发所选物理声卡输入和输出，后段提供虚拟总线。
- 每组虚拟总线提供 Windows 可识别的播放和录音设备；默认至少一组，可按需增加。
- 跳线面板按声道接线，立体声通道组提供联动音量、整组静音、显示选择和内部备注，显示为 `原名 (备注)`。
- 跳线面板显示流向和目标色渐变；紧凑路由矩阵按单声道交叉连接。
- 应用声音采集、场景保存、DAW 启动时自动运行、托盘控制和宿主生命周期跟随。
- 启动时后台检查新版本；在“关于与帮助”手动检查并打开发布页下载。
- 本机 MCP 服务：Agent 可读取通道、批量跳线、调整音量与静音；设置中启用并复制连接配置。

## 快速使用

安装配套 x64 安装包，打开软件选择实体 ASIO 声卡，或使用 WASAPI。
默认自动启动音频，保留至少一组虚拟输入与输出。按需要添加总线或应用，
从左侧输入端口连接到右侧输出端口；同一来源可以连接多个目标。
DAW 中选择 `Soon Link Pro ASIO`，其前段为物理声卡通道，后段为虚拟总线。

电平条同时用于调音量，L/R 默认联动；扬声器图标控制整个通道组。
点击组标题设置备注，输入和输出的备注独立，仅用于软件内显示。
矩阵点击方格切换连接，右键或双击调整连接；悬停查看完整名称。
在「关于与帮助 → 使用指南」点「没声音？」可以检查指定输入和输出的接线、静音、电平和虚拟录音设备。
关闭窗口收进托盘；退出请用托盘菜单。更新前保存并退出 DAW，再退出软件。

详细使用与配置位置见 [WINDOWS_AUDIO.md](WINDOWS_AUDIO.md)。

## Agent 跳线（MCP）

从 `2.4.9-dev` 起，可以让支持 stdio MCP 的 Agent 查看现有通道，预览并批量连接或断开路由，
以及调整指定通道、连线的音量和静音。MCP 入口随安装包提供，无需额外安装 Python 或 Node.js。

1. 打开 Soon Link Pro，进入“工作台设置 → Agent / MCP”。
2. 开启“允许本机 Agent 控制跳线”（默认关闭）。
3. 点击“复制 MCP 配置”，合并到 Agent 客户端的 MCP 配置中，再让客户端重新加载服务。
4. 保持 Soon Link Pro 运行；收进托盘后仍可控制，关闭开关即可停止后续控制。

默认安装路径的连接配置如下；安装在其他目录时，以软件里复制的路径为准：

```json
{
  "mcpServers": {
    "soon-link-pro": {
      "command": "C:\\Program Files\\Soon Link Pro\\SoonLinkProMcp.exe",
      "args": []
    }
  }
}
```

连接后，可以对 Agent 说：“先查看当前通道，预览把麦克风左右声道分别接到直播输入左右声道，
保留其他连线。等我确认预览后再应用。”

| 工具 | 用途 |
| --- | --- |
| `get_routing_state` | 查看通道名称、备注、稳定 key、接线、音量、静音与引擎状态 |
| `patch_routing` | 预览或一次应用多项接线、音量和静音修改 |

修改按稳定通道 key 和当前状态版本校验，一项无效则整个批次不应用；支持 `dry_run` 预览。
MCP 按单声道精确操作，立体声需分别指定 L／R；未指定的接线保持原样。
接线、推子和通道静音沿用自动保存，全部静音仅在本次运行有效。
服务仅接受本机连接；启用后 Agent 可以改变正在播放的声音。
当前工具只操作已有通道，不添加应用或总线、不更换设备、不切换场景，也不自动启动音频引擎。

完整参数、更多示例与故障排查见 [MCP 使用说明](docs/MCP.md)。

## 环境

- Windows x64，Rust stable 的 `x86_64-pc-windows-msvc` 工具链。
- Visual Studio C++ Build Tools 与 Windows SDK（需要链接器和 `rc.exe`）。
- 虚拟 Windows 音频设备使用 usbip-win2；安装驱动需要管理员权限。
- 应用回录需要系统提供进程回录 API；物理 ASIO 设备应安装对应厂商驱动。

## 编译

在仓库目录执行：

```powershell
cargo build --locked --release --workspace
```

也可运行：

```powershell
.\scripts\build.ps1
```

输出为 `target\release\SoonLinkPro.exe`、`SoonLinkProMcp.exe` 和 `patchbay_asio.dll`。
三个文件配套放置；MCP 入口不需要额外安装 Python 或 Node.js。
DLL 文件名和注册标识作为安装接口保持稳定。
仓库不包含用户配置、驱动二进制、编译缓存或发布压缩包。

## 自行构建安装包

准备 Inno Setup 6 与 usbip-win2 0.9.8.1 x64 原厂安装器，然后执行：

```powershell
.\scripts\build.ps1 -MakeInstaller `
  -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' `
  -DriverInstaller 'D:\Downloads\usbip-win2-0.9.8.1-x64.exe'
```

脚本校验驱动 SHA256，暂存运行文件到 `build\payload`，安装包输出到 `dist`。
只有运行安装包才会注册 ASIO 和安装驱动；编译脚本不安装它们。
更新安装保留 `%LOCALAPPDATA%\SoonLinkPro` 下的配置、场景和备注。
打包脚本不把源码放入安装包。

## 代码结构

| 目录 | 内容 |
| --- | --- |
| `src` | 界面、路由引擎、声卡连接、应用采集与托盘 |
| `bridge` | 共享内存协议、音频队列和生命周期通信 |
| `driver` | ASIO COM DLL |
| `vendor/usbip-audio` | 固定版本的 USB/IP 音频实现及上游许可证 |
| `assets` | 图标、挚彬Club Logo 和第三方声明 |
| `installer` | Inno Setup 安装脚本及中文语言文件 |
| `docs` | 接口资料与实现约定 |

## 许可证与第三方组件

本项目使用 [MIT 许可证](LICENSE)：允许免费使用、修改、商用和再分发。
**免费开源不等于放弃版权；复制或分发本软件及其实质性部分时，必须保留版权声明和许可文本。**
这同样适用于修改版和二进制安装包。MIT 不要求修改版公开源码，也不强制保留界面中的作者署名。
分发时如何保留声明、品牌使用与附加条款的区别，见 [许可与版权说明](docs/LICENSING.md)。

第三方组件的版权和许可见 [THIRD_PARTY_NOTICES.md](assets/THIRD_PARTY_NOTICES.md)、
`assets/upstream-licenses` 和 `vendor/usbip-audio/LICENSE`。
第三方组件继续遵循各自许可证；项目品牌与 Logo 不表示对衍生产品的背书。
ASIO 是 Steinberg 的商标，Windows 是 Microsoft 的商标；名称仅用于接口说明。

## 参与开发与自动构建

请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 和 [AGENTS.md](AGENTS.md)。
推送 `main` 后，测试与构建通过就会为新版本自动创建 `v<版本号>` 标签和独立 Release。
开发版保留 `-dev` 后缀；GitHub 发布设为 Latest，让首页 Releases 直接显示最新版本。
各版本与安装包分别保留，不覆盖历史发布。
相同版本号再次推送只生成测试安装包；PR 和手动运行也只构建测试包。
下载校验、产物和触发规则见
[BUILD_AND_RELEASE.md](docs/BUILD_AND_RELEASE.md)。安装包及构建 artifact 不包含源码。
本项目 EXE 和 ASIO DLL 尚未签名，随包 USB/IP 驱动保留原厂签名。

## 当前状态

当前为 `2.4.15-dev` 测试版。请配套更新主程序和 ASIO DLL。延迟、音量过大或怀疑重复监听时，请打开「关于与帮助 → 使用指南 → 音量与叠加诊断」。自动构建结果可在仓库 Actions 页面查看。

编译完成不等于通过 DAW、安装、听音、延迟或 Live 验收。实际使用前需要在目标设备验证。
