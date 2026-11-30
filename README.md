# MailMuse

本地优先的开源邮件客户端：**Rust 后端 + Tauri v2 桌面外壳 + 无构建步骤的前端**，界面按 Gmail 的操作习惯组织，AI 能力全部走你自己配置的模型（BYOK 或本地 Ollama），邮件正文不经过任何中转服务器。

```
MailMuse_x.y.z_x64-setup.exe   # Windows 安装包（NSIS）：双击安装，无需管理员权限
MailMuse_x.y.z_x64_en-US.msi   # Windows 安装包（MSI / WiX）：面向受管部署
cargo tauri dev                 # 从源码跑
```

> 安装包由 GitHub Actions 在 `windows-latest`（MSVC）上自动构建，推送 `v*` 标签即发布到 Release 草稿，见 [安装](#安装windows) 与 [云端自动构建](#云端自动构建github-actions)。

---

## 它解决什么问题

| 需求 | 实现方式 |
| --- | --- |
| 像 Gmail 一样用 | 左侧文件夹 / 中间会话列表 / 右侧阅读窗格；窄窗口折叠为单栏；支持 `j/k`、`r`、`e`、`#`、`/`、`c` |
| Windows 客户端的样子 | Tauri v2 原生窗口（WebView2 渲染），带系统托盘；关窗口=收进托盘，后台继续收信，托盘菜单「退出」才真正结束；重复启动会聚焦已有实例 |
| 主流邮箱都能登 | OAuth2（Google、Microsoft 365）+ IMAP/SMTP（QQ、163、126、iCloud、Zoho、Fastmail、阿里云…）+ POP3 + Exchange EWS + 本机 Outlook（Simple MAPI） |
| 新邮件自己出现 | 每个 IMAP 账号常驻一条 `IDLE` 连接，服务器一有动静就同步并推给界面，新邮件弹系统通知，不用手动刷新 |
| 几千封也不会被截断 | 首次同步落地「最近 300 封」，列表滚到底自动向服务器续拉更早的邮件（每次 200 封）；每个账号各用各的 UID 游标，互不串号；垃圾邮件按 RFC 6154 `\Junk` 识别后跟着后台一起同步，读信时可一键「不是垃圾邮件」移回收件箱 |
| 长邮件串看不懂 | 一键摘要：核心结论、未决问题、截止时间、下一步动作；结果按线程缓存 15 分钟 |
| 邮件里的活会丢 | 待办提取：标题、负责人、截止日、优先级、出处（第几封），可导出 Markdown/ICS |
| 回信费脑子 | 结合线程上下文生成回复草稿，可指定语气与语言；未覆盖的问题会留 `[TODO]` 而不是瞎编 |
| 找邮件靠记忆 | Gmail 语法本地检索（`from:` `subject:` `has:attachment` `is:unread` `after:` `larger:`）+ 无结果时模型语义兜底 |
| 收附件 / 发附件 | 收：图片与 PDF 直接在窗口内预览，其余用系统默认程序打开或另存；原始报文可导出 `.eml`；发：拖拽或选文件，`multipart/mixed` + RFC 2231 中文文件名 |
| 写信得像 Gmail | 居中模态大窗（可缩成右下侧边窗、可最小化成标题条），正文是带浮动格式条的富文本编辑器，收件人/抄送/密送是多联系人胶囊标签（回车、逗号、分号或粘贴多个地址都能锁定，退格删最后一个），发件账号在页脚随时切换，底部一排附件/链接/图片/表情/签名/AI 工具，发送按钮带「定时发送 / 存为草稿」 |
| 自建域名邮箱要手填一堆服务器 | 填完邮箱地址自动按 Mozilla Autoconfig → DNS SRV → Exchange Autodiscover → 常见主机名 Banner 探测四级顺序找出 IMAP/POP3/SMTP/EWS，回填主机、端口与加密方式，用户只填密码 |
| 控制成本 / 防泄露 | 只填自己的 Key，或接本地 Ollama；AI 只读当前线程，检索只发主题与摘要 |
| 看外语邮件 | Google（免密钥 / 官方 Key）、Microsoft Azure、DeepL、LibreTranslate、当前 AI 模型，五选一 |
| 听/说邮件 | 系统语音朗读（13 种语言）+ 听写输入 |

---

## 架构

```
mailmuse/
  web/                   前端（无构建链，由 Tauri 在编译期嵌入）
    index.html           单页应用外壳（SVG 图标雪碧图）
    css/app.css          设计令牌 + 明暗主题 + Gmail 式布局
    js/api.js            Tauri IPC 客户端：REST 风格路径 → command 名；浏览器里回退演示数据
    js/demo.js           演示数据集与同形状的假后端
    js/app.js            状态、渲染、事件、语音、附件、Tauri 事件监听
  src-tauri/             Rust 桌面应用（Tauri v2）
    tauri.conf.json      窗口、CSP、bundle（msi + nsis）、图标
    capabilities/        前端可用的 Tauri 权限（窗口、通知、对话框、外链）
    build.rs             tauri_build + 把 Windows 资源清单链接进测试可执行文件
    src/
      main.rs            程序入口（发布版隐藏控制台窗口）
      lib.rs             Tauri Builder：状态、command 注册、托盘、单实例、事件转发
      api.rs             全部 #[tauri::command]（薄控制器）
      auth.rs            OAuth2 + PKCE（Google / Microsoft），一次性回环监听
      state.rs           应用状态、事件总线、待完成的 OAuth 握手
      error.rs           ApiError（序列化为 {status, error}）
      blob.rs            原始报文与附件落盘（SHA-256 键名，超限拒绝）
      model.rs           Address / Message / Thread / Task / 摘要结构
      store.rs           追加式 JSONL 存储（无原生依赖，崩溃安全）
      settings.rs        设置与密钥（公开展示时脱敏）
      query.rs           Gmail 风格检索语法解析与匹配
      threads.rs         基于 Message-ID / References 的会话归并
      translate.rs       六个翻译后端 + 分段
      mail/
        providers.rs     服务商预设与文件夹别名
        accounts.rs      账号 CRUD、令牌刷新、凭证解析
        imap.rs          IMAP 同步 / 标记 / 移动 / 追加（含协议探测）
        idle.rs          IMAP IDLE 推送（每账号一条长连接 + 退避重连）
        autodiscover.rs  自建域名服务器探测（Autoconfig / SRV / EWS / Banner）
        mapi.rs          本机 Outlook（Simple MAPI，运行时加载 mapi32.dll）
        smtp.rs          SMTP 发送（自建 RFC 5322 报文）
        pop3.rs          手写 POP3 客户端（隐式 TLS / STLS / 明文）
        ews.rs           Exchange Web Services（SOAP，拉 MIME 原文）
        mime.rs          MIME 解析、附件抽取与 multipart 生成
        sync.rs          统一同步编排（IMAP / POP3 / EWS / MAPI）
        scheduler.rs     定时发送队列（15 秒轮询，失败标 failed 并推事件）
      ai/
        providers.rs     OpenAI / Claude / Gemini / Ollama / 兼容端点
        assist.rs        摘要、待办、草稿、语义检索的提示词与解析
    tests/
      command_parity.rs  前后端 command 名一一对应的回归测试
    tools/               开发辅助脚本（图标生成、PE 依赖诊断）
  .github/workflows/
    release.yml         云端构建 Windows 安装包并发布到 Release 草稿
```

设计上的取舍：

- **没有 HTTP 服务器**。原先是 Axum 监听 `127.0.0.1:8787` + Edge `--app` 窗口；迁移到 Tauri 后前端通过 `invoke()` 直接调 Rust command，实时推送从 SSE 换成 Tauri 事件（`mail:event`），附件另存 / 外链打开走原生对话框与系统程序。唯一会监听端口的时刻是 OAuth 回调（见下）。
- **不引入前端构建链**。`web/` 是普通 ES 模块，改一行 CSS 刷新即可见；代价是没有组件框架，渲染靠模板字符串 + 事件委托。
- **不用数据库**。邮件是追加式的，JSONL「同一 id 后写覆盖」足够，且不需要编译器；超过 3 倍冗余时自动 compact。
- **会话归并自己算**。Gmail 的 `X-GM-THRID` 和 Exchange 的 conversationId 都是私有字段，统一走 `Message-ID` / `In-Reply-To` / `References`，缺失时退回规范化主题。
- **发送自己拼报文**。`mime::render` 负责 `Message-ID`、`In-Reply-To`、`References`、multipart/mixed 套 multipart/alternative，SMTP 只做传输，threading 不会被库改写。
- **不 import `mapi32.lib`**。MAPI 用 `LoadLibraryW` + `GetProcAddress` 运行时绑定：mingw-w64 的 UCRT 发行版不都带这个导入库，硬链还会让没装 Outlook 的机器连程序都起不来。
- **连接方式先探再连**。非标准端口上的隐式 TLS 会让「先读问候语」的客户端和服务端互相干等；`imap.rs` 连之前先用 1.5 秒探一次首字节，静默即按 TLS 处理。

---

## 安装（Windows）

到仓库的 **Releases** 页下载任一安装包，双击，按向导完成。两者都是**按当前用户安装，不需要管理员权限**，也不需要预装 Rust、Node 或 .NET。

| | |
| --- | --- |
| NSIS 安装包 `…-setup.exe` | 推荐。可选开始菜单 / 桌面快捷方式，卸载入口在「设置 → 应用 → 安装的应用」 |
| MSI 安装包 `…x64_en-US.msi` | 面向企业 / 受管部署，可用 `msiexec /i MailMuse_x.y.z_x64_en-US.msi /qn` 静默安装 |
| 程序位置 | `%LOCALAPPDATA%\Programs\MailMuse` |
| 数据位置 | `MailMuse.exe` 同级的 `data\`（默认 `%LOCALAPPDATA%\Programs\MailMuse\data`）：邮件、账号、设置、AI 密钥 |
| 运行时依赖 | Microsoft Edge WebView2 Runtime（Win11 自带；缺失时安装包会自动引导安装） |
| 自定义数据目录 | 设置环境变量 `MAILMUSE_DATA_DIR` 指向任意目录，优先级最高（放在移动硬盘 / 同步盘时用） |
| 升级 | 直接安装新版本；数据在安装目录的 `data\`，升级不覆盖 |
| 卸载 | 卸载只删程序，**不会**删除 `data\` 里的邮件与账号；想彻底清除请手动删该目录 |
| 从旧版本升级 | 旧版本把数据放在 `%APPDATA%\MailMuse`；新版本首次启动会把它复制到 `data\`（旧目录保留，不会删除） |

发布流程：维护者推送形如 `v0.2.1` 的标签后，GitHub Actions 自动编译并把两种安装包挂到一个**草稿** Release 上；点「Publish」之前对外不可见。

---

## 从源码运行

### 环境要求

| 用途 | 需要 |
| --- | --- |
| `cargo build` / `cargo test` | Rust 工具链。Windows 上 MSVC（`x86_64-pc-windows-msvc`）或 GNU（`x86_64-pc-windows-gnu` + MinGW-w64）均可 |
| `cargo tauri dev` / `cargo tauri build`（打包） | Tauri CLI：`npm install -g @tauri-apps/cli`（预编译二进制，推荐）或 `cargo install tauri-cli` |
| 打包 MSI | WiX Toolset，Tauri CLI 首次打包时自动下载 |
| 打包 NSIS | NSIS，Tauri CLI 首次打包时自动下载 |

> 在 MinGW / GNU 工具链上 `cargo install tauri-cli` 可能编译失败（依赖的 windows-sys 在该环境下的问题）。用 `npm install -g @tauri-apps/cli` 拿预编译的 CLI 即可绕开，或者干脆把打包交给 GitHub Actions（见下文），本地只跑 `cargo build` / `cargo test`。

### 开发运行

```bash
cargo tauri dev                            # 需要安装 Tauri CLI；改 web/ 自动重建
# 或者不装 CLI，直接用 cargo（前端资源在编译期嵌入，改前端后需重新 build）
cargo build --manifest-path src-tauri/Cargo.toml
./src-tauri/target/debug/mailmuse.exe
```

数据目录按以下顺序决定：环境变量 `MAILMUSE_DATA_DIR` > `MailMuse.exe` 同级的 `data\` > 当前工作目录的 `data\`（`cargo run` 且拿不到 exe 路径时）> 系统应用数据目录（`%APPDATA%\MailMuse`，仅在安装目录不可写时兜底）。目录在启动时自动创建。

### 本地打包

```bash
cargo tauri build
# 产物：
#   src-tauri/target/release/bundle/nsis/MailMuse_<version>_x64-setup.exe
#   src-tauri/target/release/bundle/msi/MailMuse_<version>_x64_en-US.msi
```

`[profile.release]` 已针对体积优化：`opt-level = "z"` + `lto = true` + `codegen-units = 1` + `panic = "abort"` + `strip = true`，发布版不弹控制台窗口（`windows_subsystem = "windows"`）。

### 云端自动构建（GitHub Actions）

`.github/workflows/release.yml` 使用官方 `windows-latest` Runner（自带 MSVC 与 Windows SDK，不存在本地 MinGW 装不上 CLI 的问题）和 `tauri-apps/tauri-action`：

| 触发 | 行为 |
| --- | --- |
| 推送 `v*` 标签（如 `v0.2.1`） | 先校验标签与 `Cargo.toml` / `tauri.conf.json` 里的版本一致，跑 `clippy`、`cargo test`，再构建 NSIS + MSI 并上传到**草稿** Release |
| 手动 `workflow_dispatch` | 同上，但以当前应用版本号（`v<version>`）建草稿 Release |

两种安装包都会作为 Release 资产上传；Release 保持草稿状态，确认无误后手动点「Publish」。

---

## 快速开始

### 1. 添加账号

**Gmail / Outlook（OAuth2，推荐）**

**装好就能点。** 应用内置了 Thunderbird 的公开桌面端 Client ID（Google 与 Microsoft 各一个），所以**不需要自己申请任何 Key**：点「使用 Google / Microsoft 登录」，在系统浏览器里登完授权页就会自动回到应用。这两个 ID 是公开信息（随 Thunderbird 一起分发），不是本项目的私有凭证。

OAuth 走 PKCE + **一次性本地回环端口**：点击登录时应用才临时绑定一个随机端口，收到回调或 3 分钟超时后立即释放，平时不监听任何端口。声明给提供方的回调地址两家不同：

- **Google**：`http://localhost:<同一端口>/callback`
- **Microsoft**：`http://localhost:<同一端口>`（根路径，**不带** `/callback`）

> 为什么是 `localhost` 而不是 `127.0.0.1`：内置的客户端在 Google / Microsoft 那边登记的回环主机是 `http://localhost`。回环地址**端口可以变、主机不能变**（RFC 8252 §7.3），所以声明里的端口每次都不同，主机和路径必须固定。
>
> 为什么两家的路径不一样：Microsoft（Entra ID）是**整串比对** `redirect_uri`，给它的值多加一段 `/callback` 会在授权页出现之前就被拒掉——`invalid_request: The provided value for the input parameter 'redirect_uri' is not valid`；Google 的桌面客户端登记的正好是 `/callback`。换自定义 Client ID 时也要按同样的路径登记（见下表）。

浏览器也不会只发一个请求过来——它还会顺手要 `/favicon.ico`，有时还有一个不发数据的分片预连接。回调监听器因此**循环收连接**，并把「走哪条路」和「带了什么」分开判断：

- **不在该提供方登记路径上的请求**（`/favicon.ico`、另一个提供方的路径、浏览器自己的探测）回 `204 No Content`，然后继续等。
- **落在登记路径上、但没有 `code`/`error` 的请求**（手输的地址、探测）回一页 HTML 说明「正在等待授权」，同样继续等。
- **落在登记路径上、`state` 也对得上的回调**：先立刻回一页 `200 OK` 的「授权成功，请返回 MailMuse」，`flush` 后关闭连接、结束监听，再去换令牌并把主窗口从最小化恢复、切到前台。浏览器必须先拿到这份文档才会离开授权页——给回调请求回 `204` 会让 Chrome 原地不动，看起来就是「点了登录一直不跳转」。

请求行是按 `\n` **完整读取**的（`BufReader` 循环 + 每次 500ms 读超时，上限 16 KiB），不会用一个固定小缓冲区截断。这不是洁癖：Google 的回调 URL 里 `state` 在 `code` 之前，整串约 1 KB；Microsoft 的 `code` 本身就超过 700 字符，整条 URL 超过 800 字节。只 `read()` 一次拿到的很可能是半行，于是「有 code 的回调」被当成「没有 code 的杂请求」——这正是之前两个症状的共同原因。查询参数用 `url::form_urlencoded` 逐个解析，不依赖参数顺序（Google 是 `state` → `iss` → `code`，Microsoft 是 `code` → `state`）。

监听器还会**同时绑定 IPv4 `127.0.0.1` 与 IPv6 `[::1]` 的同一个端口**，由同一个循环接收两边的连接：`localhost` 由浏览器解析，Windows 上常常先解析成 `::1`，只监听 v4 时跳转就会 `ERR_CONNECTION_REFUSED`。

**关不掉最后的 RST**：读完请求行后会继续把请求头**排空**再应答，应答写完先 `shutdown`（FIN）再短暂等待对端关闭。Windows 的 Winsock 在「接收缓冲区还有未读数据」时关闭套接字会发 `RST` 而不是 `FIN`，而浏览器收到紧跟在响应后的 RST 可能直接丢弃刚收到的 200 页面，于是标签页停在授权页转圈，直到 3 分钟后端口释放才「弹出 localhost 拒绝连接」——看起来就像登录永远不完成。

**网络代理**。浏览器打开授权页走的是系统代理，应用发出的**全部连接**——OAuth 换令牌/刷新令牌、IMAP/POP3/SMTP 收发信、EWS、AI、翻译——都共用 **设置 → 账号与协议 → 网络代理** 里的同一份配置，三种模式：跟随系统代理（默认，Windows 注册表 / 环境变量 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`）、直连、自定义代理（`http` 走 CONNECT 隧道、`socks5h` 由代理远程解析域名，支持可选账号密码）。保存立即生效，无需重启。邮件协议的 TLS 握手始终以原始域名为 SNI 并按其校验证书，代理只搬运字节。

**兜底：手动粘贴回调链接**。极端环境（回环端口被防火墙拦、浏览器始终不跟随跳转）下，设置 → 账号与协议 → OAuth 一键登录里有一个折叠项「浏览器卡住未自动返回？手动粘贴回调链接」：等浏览器地址栏变成 `http://localhost:…` 开头后，把整条链接复制进去点「完成登录」，后端会按与监听器完全相同的流程校验 `state`、换取令牌并保存账号，同时立即释放监听端口。链接里的 `state` 必须对应最近一次点击的登录（3 分钟内有效），过期请重新点一次登录。地址栏里显示的同样可能是被代理截断后的形态，粘贴路径有与监听器相同的恢复逻辑。

**代理改写回调请求行的恢复**。浏览器走系统代理（全局/PAC 未绕过 localhost）时，会把绝对形式请求行（`GET http://localhost:57279/callback?state=…&code=4/0AUn6…&scope=…`）交给代理；有的代理把它改写回 origin-form 时**按 URL 里最后一个 `/` 截断**而不是按 host 后第一个 `/`——Google 授权码里恰好有 `4/`，截断点落在码内，到达的请求就变成 `GET /0AUn6…&scope=…`：没有 `/callback`、没有 `?`、没有 `state`、没有 `code=` 键。监听器对这种「无头回调」做了恢复：从路径中取回码体、重新接上 `4/` 前缀并完成换取（PKCE 绑定 + 一次性随机端口 + 3 分钟时效兜底）。Microsoft 不受影响——其回调落在根路径 `/` 且授权码不含 `/`，「按最后一个 / 截断」恰好等于正确结果。根治办法是在代理软件里把 `localhost`/`127.0.0.1` 加入绕过列表，或改用 TUN 模式。

**授权日志**。每次登录的每一步（绑定端口、收到连接、路由判定、换令牌、账号入库、超时）都会追加写入数据目录下的 `oauth.log`（超过 512 KiB 自动轮转；`code`/`state` 只保留前几位，不构成重放风险）。反馈「登录卡住」时带上这个文件，就能直接定位卡在哪一步。

**Google 只授基本信息、Gmail 权限被静默丢弃**。授权 URL 申请了 `https://mail.google.com/`，但 Google 有时会只回授 userinfo 组——登录成功、账号也建了，收信时才报 `XOAUTH2 认证失败: AUTHENTICATIONFAILED Invalid credentials`。实测中 `prompt=consent` 加新版授权端点会触发这种降级，因此应用对齐了 Thunderbird / aerc 验证过的请求形态（旧版端点 `/o/oauth2/auth`、Gmail scope 排第一、不带 `prompt`），并在换令牌后校验实际授予的 scope：缺 Gmail 权限就直接报错并说明原因，不再保存一个注定收不了信的账号。旧版本存过这种账号的，删除后重新登录即可。

**想用自己的应用名义授权**（例如企业内部要求）：在 **设置 → 账号与协议 → OAuth 一键登录** 里填 Client ID 即可覆盖内置通道，留空就回到内置。自定义通道走纯 PKCE；只有你自己填了 Client Secret 才会随令牌请求发送，内置通道的 secret 不会串到自定义 ID 上。

自己注册时的登记方式：

| 提供方 | OAuth 客户端类型 | 重定向 URI（不要带端口） |
| --- | --- | --- |
| Google | 「桌面应用」 | `http://localhost/callback` |
| Microsoft | 「移动和桌面应用」→「公共客户端」 | `http://localhost`（根路径，不要加 `/callback`） |

1. Google Cloud Console → APIs & Services → Credentials → OAuth client ID → 类型选「桌面应用」，重定向 URI 填 `http://localhost/callback`；启用 Gmail API，作用域用 `https://mail.google.com/`。
2. Azure AD → App registrations →「移动和桌面应用」平台，重定向 URI 填 `http://localhost`（**根路径**，加了 `/callback` 会报 `invalid_request`）；API 权限授予 `IMAP.AccessAsUser.All`、`SMTP.Send`、`Mail.ReadWrite`。
3. 填进设置页对应输入框，点「保存 OAuth 凭据」——立即生效，不需要重启。
4. 点击「使用 Google / Microsoft 登录」，应用会**由 Rust 端直接调系统默认浏览器**打开授权页；授权完成后账号列表自动刷新。

> 环境变量仍然可用（`GOOGLE_CLIENT_ID` / `MICROSOFT_CLIENT_ID`，以及可选的 secret），优先级是「设置界面 > 环境变量 > 内置通道」。

```powershell
setx GOOGLE_CLIENT_ID "xxx.apps.googleusercontent.com"   # 可选，覆盖内置通道
setx MICROSOFT_CLIENT_ID "xxx"                           # 可选，覆盖内置通道
setx MICROSOFT_CLIENT_SECRET "yyy"                        # 可选
```

**QQ / 163 / 126 / iCloud / 自定义**

设置 → 账号与协议 → 选择服务商（会自动填好服务器与端口）→ 填邮箱 + **客户端授权码**（不是登录密码）→ 添加账号。163/126 会在登录后先发送 `ID` 命令，避免 `Unsafe Login` 报错。

**自建域名邮箱（自动发现）**

选「自定义」，**只填邮箱地址**，失焦或点「自动检测」后按四级顺序探测，命中即回填。四级不是串行等的：第 1、2 级同时发，800 ms 后仍未命中就先并行探测第 4 级里最有价值的 `mail.<domain>` 四个端口，拿到「收信 + 发信」就立刻中止其余探测——正常域名 1–3 秒出结果，完全不存在的域名最多 12 秒：

| 级别 | 手段 | 说明 |
| --- | --- | --- |
| 1 | Mozilla Autoconfig / ISPDB | `autoconfig.<domain>` → `<domain>/.well-known/autoconfig` → `autoconfig.thunderbird.net`，解析 `clientConfig` 取主机、端口与 `socketType` |
| 2 | DNS SRV（DoH 查询，双端点竞速） | `_imaps._tcp` / `_imap._tcp` / `_pop3s._tcp` / `_pop3._tcp` / `_submissions._tcp` / `_submission._tcp`，跳过 target 为 `.` 的禁用记录；命中的目标再探一次 Banner 校验，顺带纠正真实的加密方式。DoH 同时打阿里 `dns.alidns.com` 与 Cloudflare，取先给出记录的那个——两个都能在大陆直接访问，`dns.google` 已移除（大陆不可达，会让每次「没有 SRV 记录」都白等到超时） |
| 3 | Exchange Autodiscover | `autodiscover.<domain>/autodiscover/autodiscover.xml` 与 `_autodiscover._tcp`，只取 EWS 地址（不做 NTLM 认证探测） |
| 4 | 常见主机名 + Banner 探测 | `mail.` / `imap.` / `pop.` / `smtp.<domain>` 的 993·143·995·465·587，先 TLS 再 STARTTLS，用协议 Banner（`* OK` / `+OK` / `220`）确认协议 |

第 4 级最多 3 个探测同时在线，每个任务启动前随机错开 50–150 ms——自建邮局（Mailcow / Poste.io / 宝塔）的 Fail2ban 会把同一毫秒的多个 SYN 当端口扫描。`mail.<domain>` 的 993/465/587/995 与 SRV 目标遇到超时会等 300 ms 重试一次（首次 DNS 未命中、TLS 握手偏慢都能被这一次救回来），明确的 `ConnectionRefused` 则直接跳过。

「没有 SRV 记录」本身也算答复：一个解析器给出否定答案后，最多再等另一个 250 ms，不会因为某个端点慢或被墙就让整级卡在那儿。

探测结果里若有多个协议，输入框上方会出现 IMAP / POP3 / EWS 切换标签（默认 IMAP，其次 EWS），点一下即换一套服务器配置。加密方式按端口权重推断（993/995/465 → SSL，143/110/587 → STARTTLS），探测到的 `plain` 也会保留——这三档 POP3 都支持，账号里还能手动勾「明文 / 忽略证书错误」。

**Exchange（EWS）**

服务商选 `Exchange Server (EWS)`，填 `https://mail.corp.com/EWS/Exchange.asmx` + 域账号密码。走 SOAP + Basic 认证，同步时请求 `IncludeMimeContent`，所以 HTML 正文、附件与线程关系都来自原始报文，不是拼装出来的。

**本机 Outlook（MAPI）**

公司电脑上 Outlook 已经登录过 Exchange、又拿不到应用注册权限时用这个：服务商选「本机 Outlook（MAPI）」，**不用填服务器、也不用填密码**——认证走 Outlook 已有的配置文件。

- 启动时**不会**探测 Outlook。没有配置文件的机器上 `MAPILogon` 会卡几秒并弹出系统的「没有关联的电子邮件程序」警告框，所以探测只在你**添加或测试 MAPI 账号**时按需执行一次，之后结果缓存。
- 收信只覆盖默认配置文件的**收件箱**，没有文件夹、已读标记与移动；附件会从 MAPI 临时文件复制到本地，下载/预览照常。
- 发信走 `MAPISendMailW`，附件先落到临时目录再交给 Outlook，发完即删。
- 只支持与程序**同位数**的 Outlook（64 位程序配 64 位 Office）。
- 需要完整文件夹访问，请改用 EWS。

### 2. 接自己的模型

设置 → AI 模型（BYOK）：

| 提供方 | 填什么 |
| --- | --- |
| OpenAI | `sk-…`，Base URL 默认 `https://api.openai.com/v1` |
| Anthropic | `sk-ant-…`，模型如 `claude-3-5-sonnet-latest` |
| Gemini | AI Studio Key，模型如 `gemini-2.0-flash` |
| Ollama | 不用 Key，Base URL `http://127.0.0.1:11434`，先 `ollama pull qwen2.5` |
| OpenAI 兼容 | DeepSeek / 通义 / 智谱 / Moonshot / vLLM / LM Studio / OpenRouter，填对应 `base_url` |

点「测试连通性」应返回 `pong`；再点「拉取模型列表」可看到账号下可用的模型。

### 3. 翻译

设置 → 翻译，六选一：

| 服务 | 是否需要 Key | 说明 |
| --- | --- | --- |
| Google 翻译（免密钥） | 否 | 公开端点，读信用足够，高频会限流 |
| Google Cloud Translation v2 | 是 | 官方接口，按字符计费 |
| Microsoft Translator | 是 + 区域 | 中文自动用 `zh-Hans` |
| DeepL | 是 | 以 `:fx` 结尾的免费 Key 自动走 api-free |
| LibreTranslate | 否 | 自建 `http://localhost:5000`，完全离线 |
| 当前 AI 模型 | 复用模型 | 小语种/意译更自然 |

首选服务不可达时（例如在中国大陆访问 Google 公开端点），后端会自动改用你配置的模型完成这一次翻译，界面标签上会写明「首选 X 不可达，已自动切换」，不会静默失败也不会整封报错。

### 4. 语音

- 朗读：阅读窗格的喇叭按钮，或顶栏喇叭进设置。语言在「语音」里选，支持中/英/日/韩/德/法/西/葡/俄/阿/印地等。
- 听写：写信窗口的麦克风，或设置里的「测试听写」。需要 WebView2 / Chromium 内核（Web Speech API）。
- 两者都用系统引擎，不经过网络服务商。

### 5. 写信

点「写邮件 / 回复 / 转发」打开的是**居中模态窗**（约 80% 宽、85% 高，半透明遮罩 + 圆角卡片），标题栏左侧是「新邮件」或邮件主题，右上角三个按钮：**最小化**（收成一条标题条）、**退出全屏**（变成右下角侧边窗，不挡后面的列表）、**关闭**（内容暂存，重开还在）。

- **顶部**：收件人一行，右侧「抄送/密送」按需展开；主题一行；正文是纯白 `contenteditable` 区域。
- **浮动格式条**（正文底部上方，Aa 按钮开合）：撤销/重做、字体（无衬线/衬线/等宽/微软雅黑）与字号（小/正常/大/特大）、B/I/U、文字色与高亮色、左中右对齐、有序/无序列表、增减缩进、引用块、删除线、清除格式。
- **底部主操作栏**：左侧蓝色「发送」+ 右侧下拉（定时发送 / 存为草稿）、中间 Aa / 附件 / 链接 / 表情 / 图片 / 签名 / AI 写信（润色、翻译、续写、改语气）/ 麦克风、最右「放弃草稿」（二次确认）。
- 发送时同时生成 **HTML 富文本**与**纯文本兜底**两份正文，`multipart/alternative`；图片走 `cid:` 内嵌，超 20 MB 合计拒发。
- 默认签名在 设置 → 写信 里配置（支持富文本），可一键插入当前邮件，也能关掉格式条默认展开。
- 定时发送写进 `data/scheduled.jsonl`，后台每 15 秒查一次到期项；成功即删除，失败标 `failed` 并在界面提示原因，重启后仍会继续投递。

---

## 主题与外观

顶栏最右侧的主题按钮（☀/☾）打开调色盘，设置 → 外观里是同一套选择器，选中即生效并写进 `settings.json` 与 `localStorage`（下次启动先按 localStorage 还原，避免白屏闪烁，随后以后端设置为准）。

| id | 名称 | 明暗 | 底色 / 侧边栏 | 强调色 |
| --- | --- | --- | --- | --- |
| `system` | 跟随系统 | 自动 | 按 `prefers-color-scheme` 解析为 light/dark | — |
| `light` | 经典亮色 | 浅 | `#f5f6f8` / `#eaecef` | 微软蓝 `#0d63af` |
| `dark` | 经典深色 | 深 | `#1a1a1a` / `#202124` | 暗蓝灰 `#7cb6ef` |
| `sand` | 柔光米 | 浅 | `#f6f1e6` / `#ede6d8` | 暖琥珀 `#8a4e00` |
| `sage` | 鼠尾草绿 | 浅 | `#eef3ee` / `#e2eae2` | 深森绿 `#2c6349` |
| `ocean` | 静谧蓝 | 浅 | `#eef4fa` / `#e1ecf7` | 深海蓝 `#14568c` |
| `lavender` | 暮光紫 | 浅 | `#f3f0f8` / `#e9e3f3` | 靛紫 `#5b3fa8` |
| `midnight` | 午夜蓝 | 深 | `#0f172a` / `#131d33` | 亮青蓝 `#38bdf8` |

- **一套令牌，七套取值**：`web/css/app.css` 顶部每个主题只给 `--bg / --surface / --text / --accent / --on-accent …` 赋值，组件规则一律写 `var(--…)`，所以新增主题不会漏掉某个控件。派生色（`--hover`、`--danger-soft`、`--accent-line`）由 `color-mix()` 从基础令牌算出，不必逐套重复。
- **原生标题栏跟随**：`applyTheme()` 在写 `data-theme` 的同时调用 `window.__TAURI__.window.getCurrentWindow().setTheme('light' | 'dark')`，浅色系主题一律 `light`，深色系一律 `dark`；该能力缺失（浏览器调试、旧外壳）时回退到后端命令 `set_window_theme`（`Window::set_theme`），两边都失败也只吞掉异常，不影响页面。`tauri.conf.json` 里没有写死 `"theme"`，`capabilities/default.json` 额外声明了 `core:window:allow-set-theme`。
- **对比度**：正文/次要文字/强调色在所有主题下对各自底色均 ≥ 4.5:1（含选中行 `--row-selected`、次要面 `--surface-2`），`--on-accent` 保证强调色按钮上的文字始终可读；复选框的对勾是一枚按主题切换的 SVG 令牌，深色主题下自动换成深色勾。
- 写信窗口的正文区固定白底深字：那是待发送邮件的排版预览，跟着主题变色会让所见非所得。

新增一套主题：复制一个 `[data-theme="…"]` 块改颜色 → 在 `web/js/app.js` 的 `THEMES` 里加一条（`mode` 决定原生标题栏明暗，`bg/rail/accent` 只用于色板预览）。后端把 `appearance.theme` 当普通字符串存，无需改动。

---

## AI 的边界（重要）

- 摘要 / 待办 / 草稿只发送**当前打开的线程**（默认最多 40 封，正文截断到约 26k 字符）。
- 语义检索只发送候选邮件的**发件人、日期、主题、摘要片段**，不发正文。
- 设置里可开「发送前脱敏邮箱/电话」，会降低摘要质量。
- 模型返回必须是严格 JSON；解析失败会直接报错，不会把半截文本塞进界面。
- 结果按「线程 + 邮件数 + 提供方 + 模型」缓存 15 分钟，避免重复计费。

## 已知限制

- **OAuth 默认走内置通道**（Thunderbird 的公开桌面端 Client ID），开箱即可登录；想署在自己应用名下时可在设置里填自己的 Client ID，环境变量仍作兜底。内置通道属于第三方注册，Google / Microsoft 哪天轮换它就只能改用自定义 ID——这也是保留覆盖入口的原因。
- **MAPI/HTTP 仍未实现**。它是 Outlook Anywhere 用的二进制 RPC（`MS-OXCMAPIHTTP`），没有经过审计的 Rust 实现。已有的 MAPI 支持是 **Simple MAPI**（`mapi32.dll`），靠本机 Outlook 配置文件工作，只覆盖收件箱；要文件夹级访问请走 EWS。
- **MAPI 的身份是「当前登录的 Windows 用户」**，程序里无法切换配置文件，多账号需要装多个 Outlook 配置文件或在 EWS 里单独配。
- **IDLE 只在 IMAP 上生效**。POP3 天生没有推送，EWS 也没做 `StreamingSubscription`，这两类账号仍然是打开时同步 + 手动刷新。
- **自动发现靠公开信息**：域名没有 Autoconfig/SRV/Autodiscover，主机名也不落在 `mail.`/`imap.`/`pop.`/`smtp.` 上时，第四级探测会落空——此时手动填服务器即可，探测结果不影响手动输入。Exchange 探测只取 EWS 地址，不做 NTLM 认证协商。
- **定时发送依赖应用在运行**：队列存在 `data/scheduled.jsonl`，程序关掉（收进托盘不算退出）也还在；重新启动后过期的任务会立刻补发，不会丢弃。发送失败不重试——SMTP 拒绝的邮件每 15 秒重投一次只会更糟，界面会提示一次并把失败项留在磁盘上。
- **附件上限 20 MB / 封**（合计）。每封邮件的原始报文都按 48 MB 上限落盘到 `data/blobs/`，超过则只保留解析后的正文（此时无法下载原文与附件）。
- **EWS 用 Basic 认证**；OAuth 访问 EWS 需要额外的 `EWS.AccessAsUser.All` 作用域，未包含在默认流程里。
- 本地副本存在 `data/messages.jsonl`，原始报文与附件在 `data/blobs/`；删除账号会一并清理并按引用计数回收孤儿文件。
- **崩溃排查**：安装包是 GUI 子系统，没有控制台，双击即退（退出码 101）时系统事件日志也不会留记录。程序会把 panic 追加到 `data/crash.log`，遇到「点了没反应」先看这个文件。
- 浏览器演示模式（用任意静态服务器托管 `web/`，访问 `?demo=1`）里的 AI 结果是预置示例，界面会标注「演示数据」。ES 模块不能从 `file://` 直接打开，必须经 HTTP 提供。

## 安全模型

- 应用不监听任何常驻端口；唯一的监听是 OAuth 握手期间、绑定在 `127.0.0.1` 与 `[::1]` 同一随机端口上的一次性回环监听，握手结束即释放。
- 前端能力受 `src-tauri/capabilities/default.json` 约束（窗口控制、通知、对话框、外链打开），内容安全策略在 `tauri.conf.json` 的 `app.security.csp`。
- 密码与令牌只写在 `data/settings.json`；前端只能看到 `keyConfigured` 与末四位提示。
- 邮件 HTML 渲染在 `<iframe sandbox="allow-same-origin">` 沙箱里：保留邮件自带的 `<style>` 与表格排版属性（`width` / `align` / `bgcolor`…），但去掉 `script`、`iframe`、`on*`、`javascript:` 与 `@import`，并把链接点击交给系统浏览器。
- API Key 不写日志；上游错误只透传状态码与截断后的错误消息。
- 没有遥测、没有账号体系、没有云端同步。

## 开发

```bash
cd src-tauri
cargo check --all-targets            # 类型检查
cargo clippy --all-targets -- -D warnings   # lint（CI 里 -D warnings）
cargo test                           # 38 个单元测试 + 2 个前后端接口奇偶性测试
node --test web/tests/to-command.test.mjs   # 前端 toCommand 映射与后端参数封装的契约测试
```

改前端后需要重新 `cargo build`（资源在编译期嵌入）；只有 `cargo tauri dev` 会自动重建。

测试说明：

- **前后端接口奇偶性**：`tests/command_parity.rs` 读取 `web/js/api.js` 的 `toCommand` 映射和 `src/lib.rs` 的 `generate_handler!`，两边集合必须完全相等——任何一边多出或少掉一个 command 都会失败，防止「前端映射了后端没注册」这类只在运行时才炸的问题。
- **Windows 上测试可执行文件需要应用清单**：Tauri 把资源（含 Common Controls v6 清单）只链接进 bin；lib 的单元测试 harness 没有清单时，Windows 会把它绑到旧版 `comctl32`，启动即报 `STATUS_ENTRYPOINT_NOT_FOUND (0xC0000139)`。`lib.rs` 里的 `#[cfg(all(test, windows))] #[link(name = "resource")]` 与 `build.rs` 里的 `rustc-link-arg-tests` 负责把清单补进测试可执行文件。

排查工具（`src-tauri/tools/`）：

| 脚本 | 用途 |
| --- | --- |
| `pe-deps.py <exe>` | 解析 PE 导入表，按 Windows 搜索顺序逐个解析 DLL 并校验导出，定位「缺哪个入口点」 |
| `run-suppress.py <exe> [args]` | 关闭硬错误弹窗运行程序并打印真实退出码（`0xC0000139` 等） |
| `make-icon.py` | 重新生成 `assets/` 下的图标 |

排查协议问题的小抄：

- 想知道某台服务器到底支不支持 IDLE：账号卡片上的「测试连接」会在结果里附一行 `IDLE: 支持实时推送`。
- 想知道 163/QQ 的 `ID` 握手是否正常：IMAP 登录后必须连发 `ID`，服务端会回一条**未标记**的 `* ID (...)`；`imap` 3.x 之前的解析器在这里会直接 panic。
- 想知道本机 Outlook 能不能用：在账号设置里选 MAPI 后点「测试连接」，结果就是真实探测。

## License

MIT。见 [LICENSE](LICENSE)。
