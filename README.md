# MailMuse

**本地优先的开源邮件客户端。** Rust 后端 + Tauri v2 桌面外壳 + 没有构建链的前端，界面按 Gmail 的操作习惯组织；AI 全部走你自己配置的模型（BYOK 或本地 Ollama），邮件正文不经过任何中转服务器。

[简体中文](README.md) · [繁體中文](docs/README-zh-TW.md) · [English](docs/README-en.md) · [日本語](docs/README-ja.md) · [한국어](docs/README-ko.md) · [Français](docs/README-fr.md) · [Deutsch](docs/README-de.md) · [Español](docs/README-es.md)

应用界面支持简体中文、繁體中文、English、日本語、한국어、Français、Deutsch 与 Español，可在「设置 → 语言」中切换。

[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](#安装)
[![Rust](https://img.shields.io/badge/rust-1.78%2B-orange.svg)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/Tauri-v2-24c8db.svg)](https://tauri.app)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[下载最新版 MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · 免费开源

![MailMuse 主界面](docs/screenshot.png)

---

## 为什么是它

| 你想要的 | MailMuse 的做法 |
| --- | --- |
| 像 Gmail 一样用 | 左侧文件夹 / 中间会话列表 / 右侧阅读窗格；窄窗口折叠为单栏；`j/k`、`r`、`e`、`#`、`/`、`c` 快捷键 |
| 主流邮箱都能登 | OAuth2（Google、Microsoft 365）+ IMAP/SMTP（QQ、163、126、iCloud、Zoho、Fastmail、阿里云…）+ POP3 + Exchange EWS + 本机 Outlook（Simple MAPI） |
| 新邮件自己出现 | 每个 IMAP 账号常驻一条 `IDLE` 长连接，Exchange 账号常驻一条 `StreamingSubscription` 长连接；服务器一有动静就同步并推给界面，新邮件弹系统通知 |
| 几千封也不卡 | 会话复用 + 两阶段拉取（先元数据、后正文）+ `UIDVALIDITY` 增量游标；列表滚到底自动续拉更早的邮件 |
| 写一半可以随时离开 | 写信内容自动保存到草稿箱；关闭写信窗口时保存并提示。点「写邮件」开启空白新邮件，需要继续编辑时从草稿箱打开 |
| 邮件里的活会丢 | 待办提取：标题、负责人、截止日、优先级、出处，可导出 Markdown / ICS |
| 长邮件串看不懂 | 一键摘要：核心结论、未决问题、截止时间、下一步动作，按线程缓存 15 分钟 |
| 回信费脑子 | 结合线程上下文生成草稿，可指定语气与语言；未覆盖的问题留 `[TODO]` 而不是瞎编 |
| 找邮件靠记忆 | Gmail 语法本地检索（`from:` `subject:` `has:attachment` `is:unread` `after:` `larger:`）+ 无结果时模型语义兜底 |
| 附件收得下也发得出 | 收：图片与 PDF 直接在窗口内预览，其余交系统程序打开或另存，原始报文可导出 `.eml`；发：拖拽或选文件，`multipart/mixed` + RFC 2231 中文文件名 |
| 附件散在各封邮件里 | 全局附件中心按时间倒序聚合所有非内嵌附件，按文件名模糊过滤，一点即存/开，不用逐封翻找 |
| 看外语、听邮件 | 六种翻译后端可切换（含免密钥与本地部署），首选不可达时自动改用你配置的模型；系统语音朗读 + 听写 |
| 邮件多了分不清轻重 | 自适应重要度分级：垃圾箱 / VIP / 强规则 / 本地朴素贝叶斯四道判定自动定级，手动「标为重要 / 垃圾」不被同步覆盖；已读与星标与服务器双向联动 |
| 人记不全、邮件找不到人 | 本地通讯录：分组、vCard `.vcf` 一键导入导出，写信自动补全并合并「发过 / 收过」的历史往来地址，读信页直接显示对方分组 |
| 验证码要复制、长串要翻、订阅要退 | 读信增强：验证码入库时提取、一键复制；引用历史默认折叠；一键退订走发件人自己的 `List-Unsubscribe` |
| 发错就晚了 | 写信防呆：提到「附件」却忘传时弹提醒、发送后 5 秒可撤销、签名与发信别名按账号独立保存 |
| 自建域名要手填一堆服务器 | 填完邮箱地址自动按 Autoconfig → DNS SRV → Autodiscover → Banner 探测四级找出服务器，用户只填密码（[细节](docs/discovery.md)） |
| 不想被上传、不想被动计费 | 只填自己的 Key 或接本地 Ollama；AI 只读当前线程；无遥测、无账号体系、无云同步 |

## 安装

到 [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) 下载最新版安装包，双击按向导完成。**按当前用户安装，不需要管理员权限**，也不需要预装 Rust、Node 或 .NET。

| | |
| --- | --- |
| `MailMuse_x.y.z_x64-setup.exe`（NSIS） | 推荐。可选开始菜单 / 桌面快捷方式 |
| `MailMuse_x.y.z_x64_en-US.msi`（MSI） | 面向受管部署，`msiexec /i … /qn` 静默安装 |
| 程序位置 | `%LOCALAPPDATA%\Programs\MailMuse` |
| 数据位置 | 与 `MailMuse.exe` 同级的 `data\`：邮件、账号、设置、AI 密钥 |
| 自定义数据目录 | 环境变量 `MAILMUSE_DATA_DIR`（放在移动硬盘 / 同步盘时用） |
| 运行时依赖 | Microsoft Edge WebView2 Runtime（Win11 自带；缺失时安装包会引导安装） |
| 从旧版本升级 | 旧版本把数据放在 `%APPDATA%\MailMuse`，新版本首次启动会复制到 `data\`（旧目录保留不删） |
| 升级 / 卸载 | 升级直接装新版，数据不覆盖；卸载**不会**删除 `data\` |

## 快速开始

**1. 添加账号**

- **Gmail / Outlook**：点「使用 Google / Microsoft 登录」，内置公开的桌面端 Client ID，无需申请 Key（想署自己名下可在设置里覆盖，见 [OAuth 细节](docs/oauth.md)）。
- **QQ / 163 / 126 / iCloud / 自建域名**：选服务商（自动填服务器）→ 填邮箱 + **客户端授权码**（不是登录密码）。
- **Exchange / 本机 Outlook**：EWS 填 `…/EWS/Exchange.asmx`；MAPI 不用填服务器和密码，走 Outlook 已有配置文件。

**2. 接自己的模型**（设置 → AI 模型）

OpenAI、Anthropic、Gemini、Ollama（`http://127.0.0.1:11434`，先 `ollama pull qwen2.5`），或任何 OpenAI 兼容端点（DeepSeek / 通义 / 智谱 / Moonshot / vLLM / LM Studio / OpenRouter）。点「测试连通性」应返回 `pong`。

**3. 开始用**

写信是居中模态窗（可缩成侧边窗、可最小化成标题条），带浮动格式条与多收件人胶囊标签；翻译与语音朗读在阅读窗格里，都能一键切换后端或语言。

![写信窗口](docs/screenshot-compose.png)

## 架构

本地数据加密、安全等级和恢复限制见 **[安全说明](docs/security.md)**。

```
web/          前端：无构建链的 ES 模块，编译期嵌入可执行文件
src-tauri/    Rust：Tauri 外壳 + 协议实现 + 追加式 JSONL 存储
  src/mail/   imap pop3 ews smtp mapi mime sync idle poll transport autodiscover
  src/ai/     providers（OpenAI/Claude/Gemini/Ollama）+ assist（摘要/待办/草稿/检索）
```

几条刻意的取舍：

- **没有 HTTP 服务器**。前端通过 `invoke()` 直接调 Rust command，推送用 Tauri 事件；唯一监听端口的时刻是 OAuth 回调（一次性随机端口，3 分钟释放）。
- **不用数据库**。邮件是追加式的，JSONL「同 id 后写覆盖」足够且崩溃安全，行数超过存活条目 3 倍时自动 compact。
- **会话归并自己算**。统一走 `Message-ID` / `In-Reply-To` / `References`，缺失时退回规范化主题，不依赖各家私有字段。
- **发送自己拼报文**。`Message-ID`、`References`、multipart 结构都由自己写，SMTP 只做传输，threading 不会被库改写。

完整的目录树、同步流水线、传输能力矩阵见 **[docs/architecture.md](docs/architecture.md)**。

## 从源码运行

```bash
cargo tauri dev                 # 需要 Tauri CLI：npm install -g @tauri-apps/cli
cargo test --manifest-path src-tauri/Cargo.toml
```

只跑后端、不装 CLI 也可以（前端资源在编译期嵌入，改前端后要重新 build）：

```bash
cargo build --manifest-path src-tauri/Cargo.toml
./src-tauri/target/debug/mailmuse.exe
```

打包（产出 NSIS + MSI）用 `cargo tauri build`；也可以在推 `v*` 标签后交给 GitHub Actions，在 `windows-latest` 上运行依赖策略检查并构建安装包。

### 开发与测试

```bash
cd src-tauri
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
cargo test                                    # 全量单元测试 + command 奇偶性回归

node --test web/tests/to-command.test.mjs     # 前端 ↔ 后端 command 契约
```

- **前后端命令奇偶性**：`tests/command_parity.rs` 比对 `web/js/api.js` 的映射与 `lib.rs` 的 `generate_handler!`，多一个少一个都会失败。
- **Windows 测试可执行文件需要清单**：Tauri 只把资源（含 Common Controls v6 清单）链接进 bin，测试 harness 没有清单会绑到旧版 `comctl32` 并报 `STATUS_ENTRYPOINT_NOT_FOUND`；`build.rs` 的 `rustc-link-arg-tests` 负责补上。
- **排查工具**：`src-tauri/tools/` 下有 `pe-deps.py`（解析 PE 导入表定位缺失入口点）、`run-suppress.py`（关掉硬错误弹窗拿真实退出码）、`make-icon.py`（重生成图标）。

## AI 的边界

- AI 邮件功能与翻译在分别取得明确同意前不会发送邮件内容；同意仅适用于当前服务商和服务地址。
- 自动摘要默认关闭；邮箱地址和部分电话号码脱敏默认开启，但脱敏无法清除所有个人信息。
- 摘要 / 待办 / 草稿使用当前会话的有限上下文；语义检索发送搜索词和有限候选信息；翻译只发送当前邮件中选择的文本。
- AI 草稿仅供审阅，不会自动发送。外部服务的数据处理与留存受其自身政策约束。
- 模型返回必须是严格 JSON，解析失败直接报错，不会把半截文本塞进界面。
- 结果按「线程 + 邮件数 + 提供方 + 模型」缓存 15 分钟，避免重复计费。

## 安全模型

- 不监听任何常驻端口；OAuth 握手期间的监听绑定在 `127.0.0.1` 与 `[::1]` 同一随机端口，结束即释放。
- 前端能力受 `src-tauri/capabilities/default.json` 约束，内容安全策略在 `tauri.conf.json` 的 `app.security.csp`。
- 密码与令牌只写 `data/settings.json`，前端只能看到 `keyConfigured` 与末四位。
- 邮件 HTML 渲染在 `<iframe sandbox="allow-same-origin">` 里：保留邮件自带的 `<style>` 与表格排版属性，去掉 `script`、`iframe`、`on*`、`javascript:` 与 `@import`，链接交给系统浏览器。
- API Key 不写日志；上游错误只透传状态码与截断后的消息。

## 已知限制

- Simple MAPI 只覆盖收件箱，且只支持与程序同位数的 Outlook。
- **实时推送只覆盖 IMAP 与 EWS**：IMAP 用 `IDLE`，Exchange 用 `StreamingSubscription`（30 分钟长连接 + 续订）。POP3 天生没有推送。
- **POP3 没有已读状态**，本地标记不回写服务器。
- **附件上限 20 MB / 封**；原始报文按 48 MB 上限落盘。
- **定时发送依赖应用在运行**（收进托盘不算退出）；发送失败不自动重试。
- 浏览器演示模式（静态托管 `web/` 后访问 `?demo=1`）里的 AI 结果是预置示例。

完整清单见 [docs/architecture.md#已知限制](docs/architecture.md#已知限制)。

## 文档

| 文档 | 内容 |
| --- | --- |
| [docs/architecture.md](docs/architecture.md) | 目录树、设计取舍、同步流水线、传输能力矩阵、数据目录 |
| [docs/oauth.md](docs/oauth.md) | OAuth 深入：回环绕监听、代理截断恢复、自定义 Client ID |
| [docs/discovery.md](docs/discovery.md) | 服务器自动发现四级探测、各服务商填法、MAPI 限制 |
| [docs/ui.md](docs/ui.md) | 写信窗口、主题令牌、语音、翻译后端 |

## License

MIT，见 [LICENSE](LICENSE)。
