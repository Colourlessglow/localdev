# <img src="packages/localdev/assets/Localdev-128.png" alt="" width="40" align="center"> Localdev

给已运行的 HTTP 服务分配本机 HTTPS 域名。在原生窗口中填写域名、IP 和端口，多个域名默认共用本机 443。代理不会启动你的开发服务，也无需 Node.js、Caddy 或 Docker。

| 浏览器地址 | HTTP 目标 |
| --- | --- |
| `https://web.localhost` | `127.0.0.1:5173` |
| `https://api.dev.localhost` | `192.168.1.20:8080` |

## 运行

首版在 Apple Silicon Mac 上验证，需要 macOS 14 或更新版本。从源码构建需要 Rust 1.101+ 和 Xcode Command Line Tools。项目的 [mise 配置](mise.toml) 跟随 Rust `stable` 通道，NSH 依赖由 Cargo 解析。

```sh
cargo run --locked
```

双击启动的本地应用可用以下命令构建。脚本会生成本机架构的 `target/release/Localdev.app` 并做本地临时签名，不安装、不公证。

```sh
./scripts/package-macos.sh
```

运行 `mise run package:dmg` 或以下命令即可制作本机架构的 DMG。脚本直接复用 [预生成的背景和访达布局](packaging/macos/dmg)，使用 macOS 自带的 `hdiutil` 生成 LZFSE 压缩的只读 APFS 镜像，并校验 `target/release/Localdev-<版本>-<架构>.dmg`。

```sh
./scripts/package-macos.sh dmg
```

打开镜像，将 Localdev 拖到「应用程序」，推出镜像后从「应用程序」启动。镜像内的应用采用本地临时签名，尚未使用 Developer ID 签名或经过 Apple 公证。

Windows 和 Linux 的 NSH 入口尚未在真实桌面验收。Linux 构建需要 GTK 4.14+ 开发包，端口 443 可能需要额外权限。这两个平台需手动处理系统信任和 hosts 权限。

## 使用

1. 启动自己的 HTTP 服务。在「访问域名」框里输入站点名（如 `web`），点框内右侧的 `.localhost` 即可切换后缀，再填写目标 IP 和端口。站点名按原文输入，手输或粘贴都不会切换后缀。例如 `vrx.local` 配合 `.localhost` 得到 `vrx.local.localhost`。上方转发图显示访问域名、协议和非默认端口。「测试连接」显示 TCP 建连耗时。使用侧栏「＋」或 `⌘N` 新建更多规则。
2. 按 `⌘S` 保存规则，点侧栏底部电源按钮启动代理。Localdev 不会为 `web.localhost` 添加 hosts 条目。需要更改本机解析时，Localdev 会先列出变更，再请求系统授权。
3. 首次使用时进入「设置 → 域名与证书」，点所用后缀右侧的证书状态，选择「根证书详情」核对作用范围和 SHA-256 指纹。确认无误后从同一菜单选择「信任根证书」。macOS 会请求用户钥匙串授权。在该域名范围内添加站点或修改转发目标都可复用这份信任。使用独立信任库的客户端可能需要单独导入公开证书。
4. 用右上角按钮复制 HTTPS 地址或打开站点（`⌘↩`）。按 `⌘F` 可搜索域名、目标 IP、端口或网页标题。搜索时隐藏的草稿会保留，清除搜索即可继续编辑。更改目标后保存即可生效，已更改或停用规则的旧连接会关闭。
5. 关闭窗口后，单击 macOS 菜单栏图标会展开快捷面板，可直接启停代理、打开或复制站点 HTTPS 地址、进入主窗口或新建规则；代理停止时图标会变淡。右击可启停代理、打开主窗口、进入设置或退出应用。停止代理、停用最后一条规则或退出应用都会释放监听端口。下次启动应用时会尝试恢复已启用的规则。

## 设置

通过侧栏齿轮、应用菜单或 `⌘,` 打开设置。默认后缀和开关在点选后生效。端口在按回车或离开输入框时应用。若操作失败，界面会显示原因并保留原配置。点返回或按 Esc 回到规则页，正在编辑的代理规则会保留，仍需单独保存。

- **默认后缀**。在「域名与证书」中选择新建规则的默认后缀，初始为 `.localhost`。每条规则都可以单独切换后缀。更改默认值不会影响已有规则或证书信任。内置的 `.local` 用于[局域网设备发现](https://www.rfc-editor.org/rfc/rfc6762.html#section-3)，使用前请避开已有设备名，并核对 hosts 预览。
- **自定义父域名**。默认关闭。开启「允许自定义父域名」后输入自己控制的域名（如 `dev.example.com`），点「添加」或按回车立即添加。规则编辑器会提供对应后缀，站点名填 `@` 可直接使用父域名本身。移除或关闭前需确保已启用的规则仍有可用后缀。若操作会更换正在使用的根证书，Localdev 会列出受影响的站点并请求确认。该父域及其子域共用根证书，优先使用最长匹配的父域。不会自动推断或授权更大的范围。公共后缀（如 `co.uk`）不允许添加。升级时，原有超出范围的规则会保留为停用状态。重新启用前请添加匹配的父域。若提示本机解析待同步，请点「同步解析」核对 hosts 变更。
- **根证书**。每个后缀旁都显示对应的证书状态。`.localhost` 的根证书在首次启动时生成，`.local` 的根证书在首次保存已启用的对应规则时生成。尚未生成时，界面会说明生成条件。已有证书可点状态查看「根证书详情」，并根据当前状态选择「信任根证书」或「移除信任」。移除信任会影响共用这份根证书的所有站点。旧版 `.localhost` 根证书和私钥会原样保留。若证书还包含 `.test`，界面会注明，Localdev 仅用它签发 `.localhost` 的站点证书。
- **网络**。HTTPS 默认使用 443，可改为其他端口，例如 `https://web.localhost:8443`。可选的 HTTP 跳转默认关闭。开启前可以先指定 HTTP 端口，默认值为 80。关闭跳转时不监听该端口。仅对已启用的域名返回临时跳转（307），保留路径和查询参数。初始 HTTP 请求使用明文。两个监听端口必须不同，且不能与本机转发目标冲突。
- **端口冲突**。运行中修改端口会先尝试绑定新端口，失败则保留原服务和已保存的配置。代理停止时修改端口，下次启动时才会绑定。若需互换两个协议的端口，请先停止代理。与 Kiri 等工具共存时可为其中一个应用指定其他端口，Localdev 不会主动结束其他进程。

## 数据与权限

- **网页标题与图标。** 代理运行时，Localdev 会为已启用的回环地址规则读取网页。点击窗口上方的站点图标可以重新读取。局域网及其他非回环目标只在点击时读取。请求直接发往规则指定的 HTTP 服务，只读取首页、同源图标和同源跳转，不运行网页脚本，也不向第三方查询域名。支持 HTML 中声明的图标、内嵌图片和 `/favicon.ico`，未找到时显示域名首字母。结果仅缓存在内存中。

- **局域网后端。** 从 macOS 15 起，首次测试连接、读取网站信息或转发到同一局域网内的设备时，系统可能请求「本地网络」权限。选择「允许」后，若第一次连接失败，请再次测试或刷新页面。可在「系统设置 → 隐私与安全 → 本地网络」中更改 Localdev 的权限。只连接 `127.0.0.1` 或 `::1` 无需此权限。授权后代理入口仍只限本机使用。详见 [Apple 本地网络设置](https://support.apple.com/zh-hans/guide/mac-help/mchla4f49138/mac)。
- **验证权限。** 请从访达打开打包后的 `Localdev.app`，使用自己控制的局域网服务验证。终端启动的命令行程序可能享有豁免。当前使用临时签名，重新构建后系统可能再次询问。详见 [Apple TN3179](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)。
- 配置在 macOS 的 `~/Library/Application Support/dev.localdev.desktop/proxy/config.json`。设置 `LOCALDEV_DATA_DIR` 可以指定应用数据根目录。请勿将该目录放在代码仓库或同步盘。
- 只对已启用的精确站点名签发服务证书。`.cer` 是公开根证书，`.key` 是私钥，请勿分享。系统信任和 hosts 条目不会随退出自动移除。移除后缀后，仍受信任的根证书会列在「其他已信任的根证书」中。卸载前请在「设置 → 域名与证书」中移除信任，再停用或删除规则并核对 hosts 清理预览。
- 浏览器到本机代理使用 HTTPS/WSS。到指定 IP 的后端连接是 HTTP/WS 明文，仅适合可信网络。上游收到原始访问域名作为 Host，非默认 HTTPS 端口会包含在 Host 中。若开发服务器限制 Host，请单独允许该域名。
- 本机接入支持 HTTP/1.1、HTTP/2 和 WebSocket，保留路径和查询参数。macOS 上直接绑定回环低端口无权限时，套接字先限定到 lo0 再绑定，同时校验连接两端均为回环地址。

## 开发和测试

日常开发和测试默认使用 `line-tables-only`，保留回溯中的文件名和行号，减少构建目录占用。需要在调试器中查看局部变量和参数时，使用完整的 `debug` 配置。

| 用途 | 日常开发 | 完整调试 |
| --- | --- | --- |
| 只编译 | `mise run build` | `mise exec -- cargo build --locked --profile debug` |
| 编译并运行 | `mise run dev` | `mise exec -- cargo run --locked --profile debug` |
| 运行测试 | `mise run test` | `mise exec -- cargo test --workspace --locked --profile debug` |

`dev` 和 `debug` 都将可执行文件写到 `target/debug/localdev`。切换配置时，Cargo 可能保留两套中间产物。在 macOS 上运行 `mise run package debug` 可生成带完整调试信息的 `target/debug/Localdev.app`。

`mise run check` 检查格式、Clippy 和打包脚本语法。自动测试用临时目录、独立证书和临时回环端口，不安装 CA 或写系统 hosts。应用源码在 [packages/localdev](packages/localdev)，HTTPS 和 WebSocket 端到端测试在 [tests.rs](packages/localdev/src/tests.rs)。

Release 构建启用完整链接时优化（`lto = "fat"`），用更长的链接时间换取更小的可执行文件。日常开发和默认测试不受影响。需要快速试编 Release 时，可临时运行 `CARGO_PROFILE_RELEASE_LTO=thin mise exec -- cargo build --release --locked`。

界面和 SVG 文字使用系统字体。Localdev 保留了 NSH 的 SVG 支持，通过 `woff-gate` 省去未使用的 WOFF 和 WOFF2 字体解码器。如果将来要注册这两种格式的自带字体，先移除该开关。

Release 通过 `trim-paths = "object"` 重映射编译器写入可执行文件的本机源码路径。部分较大的界面构建函数使用 `#[optimize(size)]` 控制体积，代理转发仍使用默认的 Release 优化级别。域名处理和图标抓取使用新版标准库 API，非默认 HTTPS 端口用 `NumBuffer` 在栈上格式化。

## 许可与来源

Localdev 使用 [Apache License 2.0](LICENSE)，版权与归属说明见 [NOTICE](NOTICE)。部分代理和证书逻辑源自本项目对 Vercel Labs [Portless 0.19.0](https://github.com/vercel-labs/portless/tree/c67c4220f8e0442144f8f52470b79ed675e16d31) 的 Rust 改写。Localdev 沿用了其中的 HTTP/2 实现，调整了转发、连接池和证书签发逻辑，以支持按 IP 和端口连接后端、按域名后缀管理证书。
