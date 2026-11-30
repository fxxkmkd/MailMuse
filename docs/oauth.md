# OAuth 2.0 登录（Google / Microsoft）

MailMuse 开箱就能用 Google / Microsoft 账号登录：应用内置了 Thunderbird 的公开桌面端 Client ID（两家各一个），它们是随 Thunderbird 一起分发的公开信息，不是本项目的私有凭证。想署在自己应用名下时可以在设置里覆盖。

- 流程：Authorization Code + **PKCE**（`S256`），不使用隐式模式。
- 回调：点击登录时**临时**绑定一个随机回环端口，收到回调或 3 分钟超时后立即释放。应用平时不监听任何端口。
- 声明给提供方的回调地址两家不同：

| 提供方 | 回调地址 | 原因 |
| --- | --- | --- |
| Google | `http://localhost:<端口>/callback` | 内置客户端在 Google 登记的路径就是 `/callback` |
| Microsoft | `http://localhost:<端口>` | Entra ID 整串比对 `redirect_uri`，多一段 `/callback` 会在授权页出现前被拒（`invalid_request`） |

用 `localhost` 而不是 `127.0.0.1`：提供方登记的回环主机是 `http://localhost`。按 RFC 8252 §7.3，回环地址**端口可以变、主机不能变**，所以每次都换端口，主机与路径必须固定。

## 监听器要处理的不只是那一次回调

浏览器不会只发一个请求过来，它还会顺手要 `/favicon.ico`，有时还有一个不发数据的分片预连接。回调监听器因此**循环收连接**，把「走哪条路」和「带了什么」分开判断：

- 不在该提供方登记路径上的请求（`/favicon.ico`、另一个提供方的路径、浏览器探测）→ `204 No Content`，继续等。
- 落在登记路径上、但没有 `code`/`error` 的请求（手输地址、探测）→ 回一页 HTML 说明「正在等待授权」，继续等。
- 落在登记路径上、`state` 也对得上的回调 → 先立刻回 `200 OK` 的「授权成功，请返回 MailMuse」，`flush` 后关闭连接、停止监听，再去换令牌并激活主窗口。

浏览器必须先拿到这份文档才会离开授权页——给回调请求回 `204` 会让 Chrome 原地不动，看起来就是「点了登录一直不跳转」。

请求行按 `\n` **完整读取**（`BufReader` 循环 + 每次 500 ms 读超时，上限 16 KiB），不用固定小缓冲区截断。这不是洁癖：Google 的回调 URL 里 `state` 在 `code` 之前、整串约 1 KB；Microsoft 的 `code` 本身就超过 700 字符。只 `read()` 一次拿到的很可能是半行，于是「有 code 的回调」被当成杂请求——这正是「登录卡住」的根因之一。查询参数用 `url::form_urlencoded` 逐个解析，不依赖顺序（Google 是 `state → iss → code`，Microsoft 是 `code → state`）。

监听器同时绑定 IPv4 `127.0.0.1` 与 IPv6 `[::1]` 的同一端口：Windows 上 `localhost` 常先解析成 `::1`，只监听 v4 会 `ERR_CONNECTION_REFUSED`。

## 关不掉最后的 RST

读完请求行后会继续把请求头**排空**再应答，应答写完先 `shutdown`（FIN）再短暂等待对端关闭。Windows 的 Winsock 在「接收缓冲区还有未读数据」时关闭套接字会发 `RST` 而非 `FIN`，浏览器收到紧跟响应后的 RST 可能丢弃刚拿到的 200 页面，于是标签页停在授权页转圈，3 分钟后端口释放才报「拒绝连接」。

## 代理

浏览器打开授权页走系统代理，应用发出的**全部连接**——换令牌/刷新令牌、IMAP/POP3/SMTP、EWS、AI、翻译——都共用 **设置 → 账号与协议 → 网络代理** 里的同一份配置：

| 模式 | 行为 |
| --- | --- |
| 跟随系统（默认） | Windows 注册表 / 环境变量 `HTTPS_PROXY`、`HTTP_PROXY`、`ALL_PROXY` |
| 直连 | 忽略系统代理 |
| 自定义 | `http` 走 CONNECT 隧道；`socks5h` 由代理远程解析域名；支持可选账号密码 |

保存立即生效，无需重启。邮件协议的 TLS 握手始终以原始域名为 SNI 并按其校验证书，代理只搬运字节。

### 代理改写请求行的恢复

浏览器走系统代理（全局 / PAC 未绕过 localhost）时会把绝对形式请求行交给代理；有的代理改写回 origin-form 时**按 URL 里最后一个 `/` 截断**，而不是按 host 后第一个 `/`。Google 授权码里恰好有 `4/`，截断点落在码内，到达的请求就变成 `GET /0AUn6…&scope=…`：没有 `/callback`、没有 `?`、没有 `state`、没有 `code=`。

监听器对这种「无头回调」做了恢复：从路径取回码体、重新接上 `4/` 前缀并完成换取（PKCE 绑定 + 一次性随机端口 + 3 分钟时效兜底）。Microsoft 不受影响——回调落在根路径 `/` 且授权码不含 `/`。

根治办法是在代理软件里把 `localhost` / `127.0.0.1` 加入绕过列表，或改用 TUN 模式。

## 兜底：手动粘贴回调链接

设置 → 账号与协议 → OAuth 一键登录里有一个折叠项「浏览器卡住未自动返回？手动粘贴回调链接」：等地址栏变成 `http://localhost:…` 开头后，把整条链接粘进去点「完成登录」，后端按与监听器完全相同的流程校验 `state`、换取令牌并保存账号。`state` 必须对应最近一次点击的登录（3 分钟内有效）。粘贴路径有与监听器相同的「被截断」恢复逻辑。

## Google 只授基本信息怎么办

授权 URL 申请了 `https://mail.google.com/`，但 Google 有时只回授 userinfo 组——登录成功、账号也建了，收信时报 `XOAUTH2 认证失败: AUTHENTICATIONFAILED Invalid credentials`。实测中 `prompt=consent` 加新版授权端点会触发这种降级，因此应用对齐了 Thunderbird / aerc 验证过的请求形态（旧版端点 `/o/oauth2/auth`、Gmail scope 排第一、不带 `prompt`），并在换令牌后**校验实际授予的 scope**：缺 Gmail 权限就直接报错并说明原因，不保存一个注定收不了信的账号。旧版本存过这种账号的，删除后重新登录即可。

## 用自己的应用名义授权

在 **设置 → 账号与协议 → OAuth 一键登录** 填 Client ID 即可覆盖内置通道，留空回到内置。自定义通道走纯 PKCE；只有自己填了 Client Secret 才会随令牌请求发送，内置通道的 secret 不会串到自定义 ID 上。

| 提供方 | 客户端类型 | 重定向 URI（不带端口） |
| --- | --- | --- |
| Google | 「桌面应用」 | `http://localhost/callback` |
| Microsoft | 「移动和桌面应用」→「公共客户端」 | `http://localhost`（根路径，不要加 `/callback`） |

1. Google Cloud Console → APIs & Services → Credentials → OAuth client ID →「桌面应用」，重定向 URI 填 `http://localhost/callback`；启用 Gmail API，作用域用 `https://mail.google.com/`。
2. Azure AD → App registrations →「移动和桌面应用」平台，重定向 URI 填 `http://localhost`；API 权限授予 `IMAP.AccessAsUser.All`、`SMTP.Send`、`Mail.ReadWrite`。
3. 填进设置页对应输入框 →「保存 OAuth 凭据」，立即生效。
4. 点「使用 Google / Microsoft 登录」，Rust 端会直接调系统默认浏览器打开授权页。

环境变量仍可用，优先级为 **设置界面 > 环境变量 > 内置通道**：

```powershell
setx GOOGLE_CLIENT_ID "xxx.apps.googleusercontent.com"
setx MICROSOFT_CLIENT_ID "xxx"
setx MICROSOFT_CLIENT_SECRET "yyy"   # 可选
```

## 诊断

每次登录的每一步（绑定端口、收到连接、路由判定、换令牌、入库、超时）都会追加写入 `data/oauth.log`（超过 512 KiB 轮转；`code`/`state` 只保留前几位）。反馈「登录卡住」时带上这个文件即可定位卡点。
