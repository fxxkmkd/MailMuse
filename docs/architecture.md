# 架构与实现细节

MailMuse 是一个 Tauri v2 桌面应用：Rust 负责所有网络、存储与协议，前端是一份没有构建链的 ES 模块集合，在编译期被嵌进可执行文件。

## 目录

```
mailmuse/
  web/                       前端（无构建链，由 Tauri 在编译期嵌入）
    index.html               单页应用外壳（SVG 图标雪碧图）
    css/app.css              设计令牌 + 明暗主题 + Gmail 式布局
    js/api.js                IPC 客户端：REST 风格路径 → command 名；浏览器里回退演示数据
    js/demo.js               演示数据集与同形状的假后端
    js/app.js                状态、渲染、事件、语音、附件、Tauri 事件监听
    tests/                   前端契约测试（toCommand 映射、调用清单）
  src-tauri/                 Rust 桌面应用
    tauri.conf.json          窗口、CSP、bundle（msi + nsis）、图标
    capabilities/default.json  前端可用的 Tauri 权限（窗口、通知、对话框、外链）
    build.rs                 tauri_build + 把 Windows 资源清单链接进测试可执行文件
    src/
      main.rs                程序入口（发布版隐藏控制台窗口）
      lib.rs                 Builder：状态、command 注册、托盘、单实例、事件转发
      api.rs                 全部 #[tauri::command]（薄控制器）
      auth.rs                OAuth2 + PKCE（Google / Microsoft），一次性回环监听
      state.rs               应用状态、事件总线、每账号同步锁、未完成的 OAuth 握手
      error.rs               ApiError（序列化为 {status, error}）
      blob.rs                原始报文与附件落盘（SHA-256 键名，超限拒绝）
      model.rs               Address / Message / Thread / Contact / Task / 摘要结构
      store.rs               追加式 JSONL 存储（无原生依赖，崩溃安全）
      move_queue.rs          文件夹变更的后台云端队列（按账号 FIFO、合并去重、幂等容错）
      contacts.rs            联系人 CRUD、收件人记忆、写信补全聚合、vCard 3.0 导入导出
      classifier.rs          朴素贝叶斯分级（中文 2-gram + ASCII 分词）与四级优先级
      extract.rs             验证码 / 引用尾巴 / 退订目标 / Message-ID 归一化（纯函数，无 panic）
      settings.rs            设置与密钥（公开展示时脱敏）
      paths.rs               数据目录解析（环境变量 > exe 同级 > cwd > 应用数据目录）
      proxy.rs               代理配置：跟随系统 / 直连 / 自定义（CONNECT、socks5h）
      query.rs               Gmail 风格检索语法解析与匹配
      threads.rs             基于 Message-ID / References 的会话归并
      translate.rs           六个翻译后端 + 分段
      trace.rs               诊断日志（stderr + data/trace.log 滚动）
      util.rs                时间戳等小工具
      mail/
        providers.rs         服务商预设与文件夹别名
        accounts.rs          账号 CRUD、令牌刷新、凭证解析、清池
        transport.rs         TCP/TLS 建连（代理隧道、SNI、keepalive、首字节探测）
        imap.rs              IMAP：会话池、两阶段拉取、标记/移动/追加
        idle.rs              IMAP IDLE 推送（每账号一条长连接 + 退避重连）
        poll.rs              轮询兜底与“窗口获焦即同步”（并发上限 4）
        sync.rs              统一同步编排（IMAP / POP3 / EWS / MAPI）
        pop3.rs              手写 POP3 客户端（隐式 TLS / STLS / 明文）
        ews.rs               Exchange Web Services（SOAP，拉 MIME 原文）
        mapi.rs              本机 Outlook（Simple MAPI，运行时加载 mapi32.dll）
        smtp.rs              SMTP 发送（自建 RFC 5322 报文）
        mime.rs              MIME 解析、附件抽取与 multipart 生成
        autodiscover.rs      自建域名服务器探测（Autoconfig / SRV / EWS / Banner）
        scheduler.rs         定时发送队列（15 秒轮询，失败标 failed 并推事件）
      ai/
        providers.rs         OpenAI / Claude / Gemini / Ollama / 兼容端点
        assist.rs            摘要、待办、草稿、语义检索的提示词与解析
    assets/                  图标（PNG / ICO）
    tests/command_parity.rs  前后端 command 名一一对应的回归测试
    tools/                   开发辅助脚本（图标生成、PE 依赖诊断、资源嵌入）
  .github/workflows/
    release.yml              云端构建 Windows 安装包并发布到 Release 草稿
```

## 设计取舍

- **没有 HTTP 服务器**。原先是 Axum 监听 `127.0.0.1:8787` + Edge `--app` 窗口；迁到 Tauri 后前端通过 `invoke()` 直接调 Rust command，实时推送从 SSE 换成 Tauri 事件（`mail:event`），附件另存 / 外链打开走原生对话框与系统程序。唯一会监听端口的时刻是 OAuth 回调。
- **不引入前端构建链**。`web/` 是普通 ES 模块，改一行 CSS 刷新即可见；代价是没有组件框架，渲染靠模板字符串 + 事件委托。
- **不用数据库**。邮件是追加式的，JSONL「同一 id 后写覆盖」足够，且不需要编译器；行数超过存活条目 3 倍时自动 compact。
- **会话归并自己算**。Gmail 的 `X-GM-THRID` 和 Exchange 的 conversationId 都是私有字段，统一走 `Message-ID` / `In-Reply-To` / `References`，缺失时退回规范化主题。
- **发送自己拼报文**。`mime::render` 负责 `Message-ID`、`In-Reply-To`、`References`、multipart/mixed 套 multipart/alternative，SMTP 只做传输，threading 不会被库改写。
- **不 import `mapi32.lib`**。MAPI 用 `LoadLibraryW` + `GetProcAddress` 运行时绑定：mingw-w64 的 UCRT 发行版不都带这个导入库，硬链还会让没装 Outlook 的机器连程序都起不来。
- **连接方式先探再连**。非标准端口上的隐式 TLS 会让「先读问候语」的客户端和服务端互相干等；`transport.rs` 连之前先用 1.5 秒探一次首字节，静默即按 TLS 处理。

## 同步流水线

同一份编排服务四种传输（IMAP / POP3 / EWS / MAPI），差别都在 `fetch_role()` 里：

| 环节 | 做法 |
| --- | --- |
| 会话 | `imap.rs` 每账号复用最多 2 条已登录会话（空闲 180 秒驱逐、生存 30 分钟上限）；池内 socket 已被服务器回收时自动重连重试一次 |
| 增量游标 | `data/mailbox_state.jsonl` 记录每个账号+文件夹的 `uid_validity` 与 `last_uid`；服务器换了 UIDVALIDITY 就丢弃该文件夹的本地行、blob 与游标后重灌，游标只前进不后退 |
| 两阶段拉取 | 先取 `UID FLAGS INTERNALDATE` 元数据，再只对本地没有的 UID 取正文（分块 ≤120）；已知 UID 只更新 flags，不重下正文 |
| POP3 | `UIDL` 与已知集合比对，跳过已下载的邮件，不 `RETR` |
| EWS | `FindItem` 拿到头部（含 `item:Flag` / `message:IsRead`）后只对未知 item 分批 `GetItem`（每批 50）；每行同时记下 `ItemId` + `ChangeKey`，供星标/已读回写 |
| 并发 | 一账号一 task；焦点触发全量同步时最多 4 个账号并发，慢服务器不会拖住其他账号 |
| 分级 | 入库前过一遍 `classifier.rs`：按垃圾箱 / VIP / 强规则 / 贝叶斯四道判定写 `priority`，`priority_source=manual` 的行原样保留 |
| 推送 | IMAP 常驻 IDLE，240 秒心跳 `DONE` + 重连退避（1/2/5/15 秒）；EWS 常驻 `StreamingSubscription`，30 分钟长连接、`ConnectionStatus=Closed` 用同一 `SubscriptionId` 续订、订阅失效按 2/5/15/30 秒重订并立刻补同步；关闭推送设置时两者都退回轮询 |

### EWS 的三次握手

`ews.rs` 里没有 `SyncFolderItems` 状态令牌：每次同步都是一次 `FindItem` 元数据窗口 + 只对未知 `ItemId` 的 `GetItem`，等价于「增量但无状态」。真正需要服务端状态的是两处：

- **写回**：`UpdateItem` 是 `ChangeKey` 上的 compare-and-swap。成功响应里返回的新 key 必须落库（`Message.change_key`），否则「先标星再标已读」的第二次请求会以 `ErrorIrresolvableConflict` 失败；key 确实过期时，先 `GetItem` 取回当前 key 再重试一次。
- **推送**：`Subscribe` 返回的 `Set-Cookie` 是负载均衡的亲和性凭据，后续 `GetStreamingEvents` 必须原样带上，否则请求会落到不认识该订阅的节点上（实现见 `ews_push.rs`，没有启用 `cookie_store` 特性，直接透传 `Cookie` 头）。长连接响应是分块的多个 SOAP 文档，按 `</soap:Envelope>` 边界重组后再解析。

## 传输能力矩阵

| | IMAP | POP3 | EWS | MAPI |
| --- | --- | --- | --- | --- |
| 收信 | ✅ 增量 | ✅ 收件箱 | ✅ 各文件夹 | ✅ 默认配置文件收件箱 |
| 文件夹 | ✅ | ❌ | ✅ | ❌ |
| 实时推送 | ✅ IDLE | ❌ | ✅ `StreamingSubscription` | ❌ |
| 已读 / 星标写回 | ✅ | ❌ | ✅ `UpdateItem`（`message:IsRead` / `item:Flag`） | ❌ |
| 移动 / 归档 | ✅ `MOVE` / `COPY`+`EXPUNGE` | ❌ | ✅ `MoveItem` / `DeleteItem` | ❌ |
| 发信 | SMTP | SMTP | ✅ EWS `CreateItem` + `MimeContent`（`SendAndSaveCopy` 存到已发送；支持回退 SMTP） | `MAPISendMailW` |

## 文件夹变更：本地先提交，云端后同步

删除 / 归档 / 标为垃圾 / 移动 / 彻底删除都是同一个动作——改变一封邮件所在的文件夹。**命令层不碰网络**：

1. `api::commit_move` 先把新 `folder_role` 和 `local_move_at` 写进本地库，广播一条 `move` 事件，然后返回。列表、读信页、侧栏未读计数在这一刻就已经是新状态，所以「删除后立刻点已删除」看到的是已经进去的那封。
2. 真正的 `IMAP MOVE` / `EWS MoveItem` 由 `move_queue` 在后台按账号串行执行：FIFO 保证同一个账号上「先归档再彻底删除」的顺序，合并去重把连点两下的两次写入折成一次，失败只记日志——本地库已经是用户的意图，重试是下一次同步的事。
3. 云端写成功与否都不回滚本地。`local_move_at` 在 24 小时宽限内让同步信任本地文件夹（`sync::folder_after_sync`），否则慢服务器上的归档会被下一轮轮询按旧位置「送回收件箱」。
4. 远端已经不在原处（另一个客户端抢先动了它）视为已完成：IMAP 用 `UID SEARCH HEADER Message-ID` 重新定位，EWS 把 `ErrorItemNotFound` 当成功。

**Gmail 没有归档文件夹**。它的「所有邮件」是 `\All` 镜像，把信移进去等于什么都没做；`ArchivePlan` 由 LIST 输出判断服务器模型，标签型服务器走「从 INBOX 移除标签 + 本地记 `archive`」，文件夹型服务器走真正的 `MOVE`，两者都没有时只改本地。

## 已知限制

- **MAPI/HTTP 未实现**。它是 Outlook Anywhere 用的二进制 RPC（`MS-OXCMAPIHTTP`），没有经过审计的 Rust 实现。已有的 MAPI 支持是 **Simple MAPI**（`mapi32.dll`），靠本机 Outlook 配置文件工作，只覆盖收件箱。
- **MAPI 的身份是「当前登录的 Windows 用户」**，程序里无法切换配置文件；只支持与程序同位数的 Outlook。
- **POP3 没有已读状态**，本地标记不会回写服务器。
- **EWS 用 Basic 认证**；OAuth 访问 EWS 需要额外的 `EWS.AccessAsUser.All` 作用域，未包含在默认流程里。
- **移动 / 归档同样是「本地先赢，云端后跟」**：命令返回时本地库已经改完，IMAP / EWS 的写入在后台队列里补（见上一节）。EWS 的自定义文件夹没有 distinguished id，后台任务会先用 `FindFolder` 按显示名换出 `FolderId` 再 `MoveItem`。
- **星标的「谁说了算」按传输区分**（`FlagAuthority`）：本地刚改过、远端还没确认（24 小时宽限内）时以本地为准，避免下一次轮询把刚点的星打回去；其余情况 EWS 以服务器快照为准（手机上取消星标会同步回来），IMAP 则在服务器不回显 `\Flagged` 时保留本地星标（部分服务器只读该标记，照抄会丢星）。已读状态用同样规则，但星标与已读各有一条独立的守卫，互不续期。
- **EWS 实时推送依赖服务器支持 `StreamingSubscription`**：老版本或受限的 on-prem 环境会拒绝订阅，此时程序自动退回 20/45 秒轮询，功能不受影响，只是延迟高一点。
- **自动发现靠公开信息**，域名没有任何约定记录时会落空，手动填服务器即可（见 [服务器自动发现](discovery.md)）。
- **自动分级有明确的判定顺序**：垃圾箱里的邮件一律压到「低」；命中的联系人若是 VIP 一律抬到「高」；标题/正文出现强规则词的抬到「高」；带 `bulk_hint`（`List-Unsubscribe` / `Precedence: bulk`）且不是联系人的压到「低」；其余交给朴素贝叶斯，训练样本不足 10 封时弃权，改看发件人地址是否机器生成（`noreply@` 一类）来兜底。联系人永远不会被判为「低」，最低也是普通。
- **手动分级不会被同步覆盖**：用户点过「标为重要 / 标为垃圾」的邮件，`priority_source` 记为 `manual`，之后每次同步都保留该值；自动分级只改 `auto` 的行，垃圾箱规则也一样。
- **「重要」视图是并集**：星标邮件与自动判为「重点」（`priority == 2`）的邮件一起汇总，垃圾箱 / 已删除 / 草稿 / 已发送里的邮件两条都不算。列表顶部的「重点 / 通知低优」按会话判断，取会话内最响的那封：一封重点就让整个会话进「重点」，只有整条会话都是低优才进「通知低优」。
- **写信补全合并三处来源**：本地联系人（VIP 优先，其次往来次数）、你发过信的收件人、给你发过信的寄件人，按小写地址去重、同一地址取最强的那一类；系统机器地址（`noreply@` / `notification@` / `deploy@` 一类）除非用户已经把前缀打出来，否则不出现；垃圾箱、已删除、草稿里的地址不参与。查询走已加载的内存索引，不落盘也没有额外缓存，所以同步完立刻生效。
- **Gmail 的「全量镜像文件夹」不拉正文**：`[Gmail]/All Mail`、`所有邮件`、`Important`、`重要`、`Starred`（带 `\All` / `\Flagged` 属性或命中这些名字）里的邮件在 INBOX 或标签文件夹里已有一份，主动拉取会把每封信存两遍。同步时把它们当成空窗口跳过，侧栏也不显示。即便跳过，入库仍会按 `Message-ID` 在同一账号内做二次去重，保留更完整（正文非空、且在收件箱）的那一份；启动时还会跑一遍幂等清理，把历史遗留的重复行折叠掉。
- **验证码只读一次**：入库时从主题或正文开头识别 4~8 位验证码（排除年份、金额、URL 片段），存到邮件行上，列表右侧和读信页顶部各出一个「复制」按钮，无需每次渲染都扫全文。
- **读信默认折叠引用历史**：HTML 的 `blockquote` / `gmail_quote` 与纯文本的 `—— 原邮件 ——` / `On ... wrote:` 之后的部分默认收进「••• 显示引用内容」，首次展开时才建 iframe；列表摘要也会先剥掉引用尾巴再截 80 字。
- **一键退订走发件人自己的 `List-Unsubscribe`**：`https://` 目标用系统浏览器打开，`mailto:` 目标预填写信弹窗；`List-Unsubscribe-Post: One-Click` 只是提示服务器接受 POST，客户端仍只打开页面、不替用户发 POST。
- **发信有 5 秒撤销窗口与漏附件提醒**：正文含「附件 / 见附件 / attached」等词却没有附件时会先弹确认；点发送后先关窗、倒计时 5 秒内可撤销恢复编辑，超时才真正投递。
- **签名与别名按账号保存**：签名在写新邮件时插到引用历史之前（`-- ` 分隔行）；`From` 下拉可切换主邮箱与别名，但后端只认账号 `aliases` 列表里的地址，其余静默回退主邮箱，避免 webview 伪造发件人。
- **附件中心从消息索引聚合**：按时间倒序列出所有非内嵌附件（`Content-ID` 载荷是签名 logo / 跟踪像素，跳过），支持按文件名模糊过滤，不读 blob。
- **定时发送依赖应用在运行**：队列存在 `data/scheduled.jsonl`，关掉进程也还在，重启后会立刻补发过期任务；发送失败不自动重试。
- **附件上限 20 MB / 封**（合计）。每封邮件的原始报文按 48 MB 上限落盘到 `data/blobs/`，超过则只保留解析后的正文（此时无法下载原文与附件）。
- **崩溃排查**：安装包是 GUI 子系统，没有控制台。程序会把 panic 追加到 `data/crash.log`；遇到「点了没反应」先看这个文件。

## 数据目录

| 内容 | 位置 |
| --- | --- |
| 消息索引 | `data/messages.jsonl`（追加写，同 id 后写覆盖） |
| 联系人 | `data/contacts.jsonl`（邮箱为逻辑唯一键，一行一个地址） |
| 分级词频 | `data/bayes_tokens.jsonl`、`data/bayes_meta.jsonl`（垃圾/正常计数与合计） |
| 文件夹游标 | `data/mailbox_state.jsonl` |
| 账号 / 设置 / 密钥 | `data/settings.json`（公开导出时脱敏） |
| 原始报文与附件 | `data/blobs/`（SHA-256 键名） |
| 定时发送队列 | `data/scheduled.jsonl` |
| OAuth 诊断 | `data/oauth.log`（512 KiB 轮转，不记录完整 code） |
| 崩溃记录 | `data/crash.log` |

删除账号会一并清理其邮件、blob 与文件夹游标。
