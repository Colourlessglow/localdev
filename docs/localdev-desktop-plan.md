# Localdev 桌面版实施方案

目标是让用户填写一条规则，直接在本机浏览器访问一个不带端口的 HTTPS 域名。原来的 HTTP 服务继续独立运行。使用与配置见 [README](../README.md)。

| 浏览器访问 | 实际连接的 HTTP 服务 |
| --- | --- |
| `https://web.localhost` | `127.0.0.1:5173` |
| `https://api.dev.localhost` | `192.168.1.20:8080` |

两个域名共用本机 443。域名解析到代理所在的本机，目标 IP 只用于代理向后端建立连接。首版仅接受 HTTP 和 WebSocket 后端，保留路径、查询参数、请求体和流式响应。浏览器到代理这一段使用 HTTPS/WSS，代理到远端的 HTTP 流量仍是明文。默认仅供本机访问。

## 技术选择

建议用 [NSH 的纯 Rust 模板](https://nsh.dev/docs/rust/) 做窗口，在同一进程的后台线程运行 Tokio。先在 macOS 验证。UI 只提交操作并接收状态快照，网络和系统授权不会阻塞窗口。关闭窗口可隐藏到[托盘](https://nsh.dev/modules/nsh-desktop/)，明确退出才停止代理。系统不支持托盘时保留可重新打开的窗口。登录启动放到后续版本。

[NSH 官方列出的桌面要求](https://nsh.dev/)包括 macOS 14+、Windows 10 1809+ 和 Linux GTK 4.14+。先验证现有 stable Rust 工具链、三平台依赖和[安装包](https://nsh.dev/docs/packaging/)，固定 NSH CLI 与 crate 版本。如果系统版本要求不符合用户群，再评估 [Tauri 2](https://v2.tauri.app/learn/system-tray/) 作为 GUI 备选。更换 GUI 无需更换代理。

应用在同一进程内用 Rust 实现 TLS 监听、域名路由、WebSocket 转发和连接池，直接连接规则指定的 IP 和端口。

## 最小结构

Cargo 工作区只构建 [packages/localdev](../packages/localdev)。

| 应用内部模块 | 职责 |
| --- | --- |
| `ui` | 规则列表、编辑表单、代理总开关、托盘、显示系统授权结果 |
| `controller` | 串行处理启动、停止、应用规则和读取状态，管理后台任务与失败恢复 |
| `config` | 读取应用目录的单份 JSON，校验域名和目标，原子写入 |
| `proxy` | TLS 入口、精确域名匹配、HTTP 和 WebSocket 转发、连接复用 |
| `certs`、`hosts` | 证书签发、受管 hosts 条目和必要的系统授权 |

只存用户选择，证书、监听状态、错误和连接池均由运行时管理。

```json
{
  "routes": [
    { "domain": "web.localhost", "ip": "127.0.0.1", "port": 5173, "enabled": true },
    { "domain": "api.dev.localhost", "ip": "192.168.1.20", "port": 8080, "enabled": true }
  ]
}
```

## 实现顺序与验收

### 1. 验证桌面集成

用 NSH Rust 模板验证中文输入、列表和开关、关闭后托盘重开，以及退出时 Tokio 释放监听。使用临时回环端口和模拟规则，不写系统配置。打包后实际启动应用，确认窗口关闭与应用退出的行为一致可预期。

### 2. 跑通真实代理

- [controller.rs](../packages/localdev/src/controller.rs) 管理监听与关闭。[proxy.rs](../packages/localdev/src/proxy.rs) 校验 TLS SNI 与 HTTP Host 或 HTTP/2 authority。只允许启用的完整域名，未命中时拒绝，不提供默认站点。
- [upstream_pool.rs](../packages/localdev/src/upstream_pool.rs) 按目标 IP 和端口隔离连接池与并发额度。转发时保留访问域名作为 Host，覆盖转发头中的协议、主机和端口。禁止路由指回代理自己的监听地址。
- [协议测试](../packages/localdev/src/tests.rs) 覆盖 HTTPS、HTTP/2、WebSocket 升级、自定义端口和 HTTP 跳转。
- 用两个同端口、不同 IP 的测试后端返回不同标记，交替请求并修改其中一条规则，验证 HTTP、WebSocket 和连接复用均不串流。保存后新请求按新规则转发，修改或停用规则时关闭旧连接，其他规则不受影响。

### 3. 本机 HTTPS 与系统配置

- 绑定可用的 IPv4 和 IPv6 回环地址的 443 端口。端口被占用和无权限分别报告，不能静默换端口、结束其他进程或让整个 GUI 提权。权限不足时只对必要的系统操作请求授权。
- [hosts.rs](../packages/localdev/src/hosts.rs) 对 [`.localhost`](https://www.rfc-editor.org/rfc/rfc6761.html#section-6.3) 不写 hosts。使用 `.local` 或自定义后缀时，若需要更改本机解析，先预览变更，确认后写入 Localdev 标记区。碰到冲突时提示用户解决，不覆盖已有映射。停用或删除时只清理本应用添加的条目。
- [certs.rs](../packages/localdev/src/certs.rs) 按后缀限制新根证书的签发范围，只为启用的完整域名签发站点证书。用户可以核对根证书指纹和授权范围、添加或移除信任。限制私钥访问权限，私钥不写入配置或日志。
- 分开显示代理监听、证书信任和后端连通性。真实验收用浏览器访问两个域名，检查无端口、无证书警告、刷新及开发服务器热更新可用。拒绝权限、443 冲突或后端离线须能定位原因。

### 4. 验证规则编辑与恢复

表单只需域名、IP、端口。规范化域名后查重，禁止协议、路径、通配符和无效地址，端口为 1–65535。保存前校验并预览系统变更，准备证书和临时配置，成功后替换配置并发布路由快照。失败时回滚本次受管条目和配置，保留上次可用规则，单独提示任何未完成的系统变更。

确认重启恢复、连续修改、停止释放 443、异常退出后的恢复，以及其他 hosts 条目不受影响。保留配置校验、协议、系统文件和桌面生命周期测试。
