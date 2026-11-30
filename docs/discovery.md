# 服务器自动发现

自建域名邮箱只需要填**邮箱地址**，失焦或点「自动检测」后按下表四级顺序探测，命中即回填主机、端口与加密方式，用户只填密码。

四级不是串行等的：第 1、2 级同时发，800 ms 后仍未命中就先并行探测第 4 级里最有价值的 `mail.<domain>` 四个端口，拿到「收信 + 发信」就立刻中止其余探测——正常域名 1–3 秒出结果，完全不存在的域名最多 12 秒。

| 级别 | 手段 | 说明 |
| --- | --- | --- |
| 1 | Mozilla Autoconfig / ISPDB | `autoconfig.<domain>` → `<domain>/.well-known/autoconfig` → `autoconfig.thunderbird.net`，解析 `clientConfig` 取主机、端口与 `socketType` |
| 2 | DNS SRV（DoH，双端点竞速） | `_imaps._tcp` / `_imap._tcp` / `_pop3s._tcp` / `_pop3._tcp` / `_submissions._tcp` / `_submission._tcp`，跳过 target 为 `.` 的禁用记录；命中的目标再探一次 Banner 校验，顺带纠正真实加密方式 |
| 3 | Exchange Autodiscover | `autodiscover.<domain>/autodiscover/autodiscover.xml` 与 `_autodiscover._tcp`，只取 EWS 地址（不做 NTLM 认证探测） |
| 4 | 常见主机名 + Banner 探测 | `mail.` / `imap.` / `pop.` / `smtp.<domain>` 的 993 · 143 · 995 · 465 · 587，先 TLS 再 STARTTLS，用协议 Banner（`* OK` / `+OK` / `220`）确认协议 |

细节：

- **DoH 不用 `dns.google`**。同时打阿里 `dns.alidns.com` 与 Cloudflare，取先给出记录的那个；两者在大陆都能直连，而 `dns.google` 不可达，会让每次「没有 SRV 记录」都白等到超时。
- **「没有 SRV 记录」也算答复**。一个解析器给出否定答案后，最多再等另一个 250 ms，不会因为某个端点慢或被墙就让整级卡住。
- **第 4 级并发与抖动**：最多 3 个探测同时在线，每个任务启动前随机错开 50–150 ms——自建邮局（Mailcow / Poste.io / 宝塔）的 Fail2ban 会把同一毫秒的多个 SYN 当端口扫描。
- **重试一次**：`mail.<domain>` 的 993/465/587/995 与 SRV 目标遇到超时会等 300 ms 重试一次（首次 DNS 未命中、TLS 握手偏慢都能被这一次救回来），明确的 `ConnectionRefused` 直接跳过。

探测结果里若有多个协议，输入框上方会出现 IMAP / POP3 / EWS 切换标签（默认 IMAP，其次 EWS），点一下即换一套服务器配置。加密方式按端口权重推断（993/995/465 → SSL，143/110/587 → STARTTLS），探测到的 `plain` 也会保留——这三档 POP3 都支持，账号里还能手动勾「明文 / 忽略证书错误」。

## 各服务商怎么填

**QQ / 163 / 126 / iCloud / 自定义**：设置 → 账号与协议 → 选择服务商（会自动填好服务器与端口）→ 填邮箱 + **客户端授权码**（不是登录密码）→ 添加账号。163/126 登录后会先发 `ID` 命令，避免 `Unsafe Login` 报错。

**Exchange（EWS）**：服务商选 `Exchange Server (EWS)`，填 `https://mail.corp.com/EWS/Exchange.asmx` + 域账号密码。走 SOAP + Basic 认证，同步时请求 `IncludeMimeContent` 与 `item:Flag`，HTML 正文、附件、线程关系与星标都来自服务器；发信走 `CreateItem`（服务器自己存一份到「已发送」），新邮件靠 `StreamingSubscription` 长连接推送。

**本机 Outlook（MAPI）**：服务商选「本机 Outlook（MAPI）」，**不用填服务器、也不用填密码**——认证走 Outlook 已有的配置文件。

- 启动时**不会**探测 Outlook。没有配置文件的机器上 `MAPILogon` 会卡几秒并弹系统的「没有关联的电子邮件程序」警告框，因此探测只在**添加或测试 MAPI 账号**时按需执行一次，之后缓存结果。
- 收信只覆盖默认配置文件的**收件箱**，没有文件夹、已读标记与移动；附件会从 MAPI 临时文件复制到本地。
- 发信走 `MAPISendMailW`，附件先落临时目录再交给 Outlook，发完即删。
- 只支持与程序**同位数**的 Outlook（64 位程序配 64 位 Office）。
- 需要完整文件夹访问请改用 EWS。
