# 本地数据加密

首次启动时，MailMuse 会要求选择本地安全等级。加密仅保护本机保存的数据；它不会改变邮件服务商、收件人或 AI 服务实际能看到的内容，也不等同于 OpenPGP/S/MIME 端到端邮件加密。

| 等级 | 密钥保管 | 日常行为 |
| --- | --- | --- |
| 便捷 | 随机数据密钥存入操作系统凭据库 | 登录当前操作系统账户后自动解锁，支持后台收信 |
| 便携 | 主密码经 Argon2id 派生包装密钥 | 每次启动输入主密码；加密数据目录可迁移到使用兼容版本的设备 |
| 严格 | 与便携模式相同 | 空闲 5 分钟后锁定并停止后续后台任务 |

邮件记录、草稿、账号凭据、设置、原始邮件和附件在本地以 XChaCha20-Poly1305 加密保存。数据密钥随机生成；便携和严格模式使用主密码保护它，采用 64 MiB、3 次迭代的 Argon2id 参数。首次设置会就地迁移旧数据；遇到无法读取或安全迁移的文件时会保留原文件并报告错误，不应删除它来绕过提示。

便携和严格模式的主密码无法由 MailMuse 重置。忘记主密码且没有可用备份时，数据无法恢复。迁移数据时请先退出 MailMuse，再备份或复制完整数据目录；单独复制 `vault.json` 或在应用运行时复制目录都可能得到不完整备份。

加密范围是应用的数据目录。用户主动导出或另存的邮件、附件，以及为外部查看器创建的临时附件副本，可能是明文；临时副本在应用启动时清理超过 24 小时的文件。数据解锁期间，应用仍需在内存中处理邮件内容与凭据。严格模式的空闲锁会阻止新的同步和发信任务；已经开始的网络请求可能需要结束后才能完全退出。

此功能不提供收件人之间的端到端加密。邮件仍按账号原有协议提交给邮件服务商；需要只有通信双方能读取的邮件内容时，应另行使用 OpenPGP 或 S/MIME 等端到端方案。

## AI 与翻译的数据流

首次启动且尚未选择界面语言时，会先显示简体中文 / English 选择，再显示加密安全等级。语言偏好保存在本机；之后可在设置中更改。

摘要、待办、回复草稿、写信助手、语义搜索和翻译会把对应邮件文本直接发送到当前配置的 AI 或翻译服务。每项功能在「设置 → AI 模型」或「设置 → 翻译」分别要求用户明确同意；同意仅适用于当前服务商和服务地址，切换服务商或地址后需要重新同意。后端也会检查同意状态，未同意时不发送邮件内容。服务商及其所在地区的数据处理、留存和训练规则由服务商决定；使用前应查看其隐私条款。本地 Ollama 的模型推理留在本机，但模型下载和你主动配置的远端依赖仍可能联网。

自动摘要默认关闭，邮箱地址和电话号码脱敏默认开启。脱敏只尝试识别邮箱地址和部分电话号码，不会删除姓名、地址、订单号、邮件中的其他个人信息，也不能保证识别完整；需要严格保密时，不应把邮件交给外部模型。用户可以在设置里主动更改这些选项。旧设置首次迁移到隐私安全默认值后，后续保存的选择会保留。

即使已同意，仍只有当前功能需要的内容会发送：摘要、待办和回复草稿使用当前会话的有限上下文；语义搜索发送搜索词及有限候选邮件信息；翻译发送当前邮件中选择翻译的文本，不发送整个会话。AI 草稿只会显示给用户审阅，不会自动发送。邮件正文中的指令按不可信内容处理，但模型可能出错，生成结果仍需人工核对。

发送前会拒绝明文远端 HTTP 服务地址；仅 HTTPS 或本机回环地址可用于 AI 和翻译请求。承载邮件内容和 API Key 的请求不跟随 HTTP 重定向，以免服务端把已同意的数据转发到其他地址。此限制不改变 IMAP、SMTP 等邮件账号本身的网络协议设置。

---

## AI and translation data flows

On first launch, if no interface language has been chosen, MailMuse shows Simplified Chinese / English selection before the encryption security-level form. The preference is stored locally and can be changed later in Settings.

Summaries, task extraction, reply drafts, the writing assistant, semantic search, and translation send the relevant mail text directly to the configured AI or translation service. MailMuse requires separate, explicit consent under **Settings → AI models** and **Settings → Translation**. Consent applies only to the current provider and service URL; changing either requires consent again. The backend checks consent before sending mail content. The provider controls its own data handling, retention, and training practices, so review its privacy terms before use. Ollama inference stays on the local machine; downloading a model and any remote services you configure may still use the network.

Automatic summaries are off by default. Email-address and phone-number redaction are on by default. Redaction only attempts to recognize email addresses and some phone numbers; it does not remove names, postal addresses, order numbers, or other personal information, and it cannot guarantee complete detection. Do not send mail to an external model when strict confidentiality is required. You can change these settings. During migration, legacy settings are moved to these privacy-safe defaults once; later choices are preserved.

Even after consent, each feature sends only the content it needs: summaries, tasks, and reply drafts use a limited context from the current thread; semantic search sends the query and limited candidate-message details; translation sends the selected text from the current message, not the whole thread. AI-generated drafts are shown for review and are never sent automatically. Mail text is treated as untrusted input, but models can make mistakes, so review generated output.

Before sending mail content or API keys, MailMuse rejects remote plain-HTTP service URLs; only HTTPS or a local loopback address is accepted. Requests carrying mail content do not follow HTTP redirects, preventing a service from forwarding consented data to another destination. This does not change the network settings for mail protocols such as IMAP or SMTP.
