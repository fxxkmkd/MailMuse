# MailMuse

**开源、本机优先的桌面邮件客户端。** MailMuse 使用 Rust 与 Tauri v2 构建，邮件和账号数据保存在本机，并按首次设置时选择的安全等级加密。AI 功能为可选项；启用后，相关内容会直接发送到你配置的服务，不经 MailMuse 服务器转发。

[简体中文](README.md) · [繁體中文](docs/README-zh-TW.md) · [English](docs/README-en.md) · [日本語](docs/README-ja.md) · [한국어](docs/README-ko.md) · [Français](docs/README-fr.md) · [Deutsch](docs/README-de.md) · [Español](docs/README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[下载最新版 MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT 开源

## 功能

- 以对话串组织邮件，支持本地搜索、Gmail 风格搜索条件、键盘操作和可调整的阅读窗格。
- 支持 Google / Microsoft OAuth 登录，以及 IMAP/SMTP、POP3、Exchange EWS 和 Windows Simple MAPI。
- IMAP 使用 IDLE、支持的 EWS 服务使用 StreamingSubscription 获取更新；不支持推送的服务器会使用轮询。POP3 使用轮询。
- 撰写邮件支持自动保存草稿、签名、发件别名、附件提醒和 5 秒内撤销发送；提供附件中心、本地通讯录和 EML 导出。
- 可选 AI 摘要、待办提取、回复草稿与语义搜索；可选翻译、系统语音朗读和听写。
- 首次设置时选择本地加密安全等级：系统凭据库自动解锁、主密码便携模式，或 5 分钟空闲自动锁定模式。
- 提供简体中文、繁體中文、English、日本語、한국어、Français、Deutsch 和 Español 界面。

## 安装与开始使用

从 [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) 下载 Windows 安装包并按提示安装。安装为当前用户，无需管理员权限；应用需要 Microsoft Edge WebView2 Runtime，安装程序会在缺少运行时时提供安装流程。

1. 首次启动时选择界面语言和本地数据加密等级。便携与严格模式需要设置主密码，请妥善保存。
2. 添加邮箱：按服务商登录流程授权，或选择协议并填写邮箱服务器信息。IMAP/SMTP 最常用；部分服务商需要应用专用密码。
3. AI 和翻译为选用功能，可在设置中配置服务商、模型或本地 Ollama。

## 隐私与安全

- 邮件、附件、草稿、账号凭据和设置在本机加密保存。加密保护本地数据，不提供收发双方之间的 OpenPGP / S/MIME 端到端加密。
- 便携与严格模式的主密码无法由 MailMuse 重置；忘记密码且没有备份时，加密数据无法恢复。导出的邮件或附件可能是明文。请阅读[本地加密与数据流说明](docs/security.md)。
- AI 与翻译会在各自功能中征得明确同意后，才向当前配置的服务地址发送所需内容。不同服务商的数据处理和留存政策由其决定。
- 自动摘要默认关闭，邮箱与部分电话号码脱敏默认开启；脱敏并不能移除所有个人信息。AI 生成的草稿需要人工检查，不会自动发送。
- 本机 Ollama 在本地执行模型推理。云端服务请求直接发送给你配置的提供商；MailMuse 不提供账号系统、遥测或云同步。

## 邮件协议与已知限制

- 实时推送取决于服务器：IMAP 使用 IDLE；支持 StreamingSubscription 的 EWS 服务可推送更新，否则自动轮询。POP3 没有实时推送，也不能同步服务器端已读状态。
- EWS 使用 Basic 认证；托管服务必须允许该认证方式。EWS 推送也取决于服务商的实现与策略。
- Simple MAPI 只覆盖收件箱，需要本机安装 Outlook，且 MailMuse 与 Outlook 必须使用相同的 32 位或 64 位架构。
- 单封邮件附件上限为 20 MB；原始邮件文件上限为 48 MB。
- 定时发送要求 MailMuse 保持运行；发送失败的定时任务不会自动重试。

MailMuse 当前提供 Windows 10/11 安装包。不同邮件服务商在认证、文件夹、推送和服务器策略上的差异可能影响可用功能。

## 数据位置

默认数据目录位于应用程序旁边；若该位置不可写，会回退到用户应用数据目录。可在启动前设置 `MAILMUSE_DATA_DIR` 指定其他目录。退出应用后再备份整个数据目录；其中包含邮件缓存和敏感信息。卸载应用不会自动删除数据目录。

## 文档与开发

- [架构与能力说明](docs/architecture.md)
- [OAuth 配置](docs/oauth.md)
- [邮件服务器自动发现](docs/discovery.md)
- [安全、加密与 AI 数据流](docs/security.md)
- [界面指南](docs/ui.md)

前端是 `web/` 下的原生 ES 模块，Rust/Tauri 应用位于 `src-tauri/`。运行检查：

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

推送版本标签会触发 GitHub Actions 检查依赖策略并构建 Windows 安装包。

## License

MIT，详见 [LICENSE](LICENSE)。
