# Cloudflare 端部署教程

本文把 WsBridge 的 Worker（`worker/_worker.js`）部署到 Cloudflare，并让本地的 `wsbridge` 连上它。

```
Delta Chat --socks5--> wsbridge（127.0.0.1，在你自己的设备上） --wss--> Cloudflare Worker --TCP--> 邮件 relay
      \_____ Delta Chat 与 relay 之间的 TLS 是端到端的，Worker 只看得到加密后的字节 _____/
```

## 0. 先读这一节

**服务条款。** Cloudflare 的自助订阅协议（2.2.1 节第 (j) 项，2026 年 12 月时的版本）不允许用其服务来提供 VPN 或类似的代理服务。
替客户端中转 TCP 连接的 Worker 离这个很近。请只给自己和少数认识的人使用，把白名单收紧（见第 7 节），
不要做成对外开放的服务，并且接受 Cloudflare 可能暂停账号或项目的风险。部署前请自己读一遍当前的条款。

**需要知道的限制（Workers 免费套餐，2026 年 12 月查证，以后可能变化）。**

| 项目 | 限制 | 对本项目的意义 |
|---|---|---|
| 请求数 | 每天 10 万次，Pages Functions 与 Workers 共用，UTC 0 点重置 | 一个 WebSocket 只算一次请求（升级那一次），里面的消息不计数。Delta Chat 每开一条 IMAP、SMTP 或 HTTPS 连接就是一次请求。超限时 Cloudflare 返回 1027 错误。 |
| CPU 时间 | 每次调用 10 毫秒，等待网络的时间不计入 | 中转只搬运字节，CPU 占用应该很小，但我没有在免费套餐上测过长时间的 IMAP 会话。如果出现 1102 错误（Worker exceeded resource limits），付费套餐可以提高上限。 |
| 持续时间 | 只要客户端不断开，没有硬性限制 | Cloudflare 会定期更新运行时，给运行中的连接最多 20 分钟的缓冲，连接可能被断开；Delta Chat 重连时会经 `wsbridge` 重新建立。 |
| `connect()` | 不能连 25 端口、Cloudflare 自己的 IP 段、localhost 和内网地址 | 邮件服务器不能开 Cloudflare 的代理（橙云），要用灰云域名或直接用 IP。 |
| 变量 | 每个 Worker 64 个，每个最大 5 KB | `RELAYS` 这个 JSON 必须小于 5 KB。 |

`pages.dev`、`workers.dev` 在一些国家被封锁或很慢，默认地址不通时请绑定自己的域名（第 4 节）。

## 1. 准备目录

```
mkdir bridge
cp worker/_worker.js bridge/        # 文件必须直接放在目录里，不能放在子目录
```

## 2. 部署

### 方式 A：用 wrangler 部署到 Pages（开发时用的方式）

```
npx wrangler login
npx wrangler pages project create wsbridge --production-branch main
npx wrangler pages deploy ./bridge --project-name wsbridge --branch main
```

`--branch main` 很重要：从其他分支部署出来的是**预览版**，不会出现在 `wsbridge.pages.dev` 上。
到控制台的 Workers & Pages 里能看到项目的地址。

### 方式 B：在控制台里部署到 Pages

Workers & Pages -> Create -> Pages -> Direct Upload（上传资源）。填项目名，上传 `bridge` 目录，部署。
菜单名称会不时变化；关键是目录顶层要有 `_worker.js`（Pages 称之为 "advanced mode"）。

### 方式 C：普通 Worker（不用 Pages）

在 `_worker.js` 旁边新建 `wrangler.toml`：

```
name = "wsbridge"
main = "_worker.js"
compatibility_date = "2026-12-01"
```

然后执行 `npx wrangler deploy`。文件是同一个，这种方式只在本地的 `workerd` 运行时里测过。

Worker 自己设置了 WebSocket 的二进制类型，所以兼容性日期填什么都可以。

## 3. 变量（全部可选）

不设任何变量时，Worker 会中转到客户端请求的主机（`h=`），端口限于 993、465、587、143、443。

| 变量 | 作用 |
|---|---|
| `ALLOWED_HOSTS` | 允许中转到的主机名，逗号分隔，如 `nine.testrun.org,*.example.org`。**建议设置。** |
| `ALLOWED_PORTS` | 默认 `993,465,587,143,443`。如果不需要可以去掉 `443`（Delta Chat 添加 relay 时会访问它的 HTTPS 端口）。 |
| `TOKEN` | 设置后客户端必须带 `k=<TOKEN>`（`wsbridge` 的 `--token`）。 |
| `RELAYS` | 设置后客户端必须带 `relay=<id>`，id 要落在这里的范围内（`--relay`），见第 7 节。 |
| `TARGET_HOST` | 旧用法：固定连这个地址，忽略 `h`。 |
| `DEBUG` | 设为 `1` 时，拒绝请求会返回 `400` 和原因，只在调试时使用。 |

在控制台设置：项目 -> Settings -> Variables and Secrets -> **Production**。机密值也可以用
`npx wrangler pages secret put TOKEN --project-name wsbridge` 设置。

**变量只对下一次部署生效。** 改完变量后，要把部署命令再执行一遍。

## 4. 自己的域名（建议）

项目 -> Custom domains -> Set up a custom domain。域名的 DNS 已经在 Cloudflare 上时最简单；
子域名通常也可以在别的 DNS 服务商处用 CNAME 指过来（控制台会提示需要什么）。域名生效后使用 `wss://bridge.example.org/ws`。

不要和邮件 relay 自己的域名混淆：relay 自己的域名必须保持**灰云**（只做 DNS）。

## 5. 测试

1. Worker 对普通请求是隐藏的（没开 `DEBUG` 时）：

   ```
   curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/ws       # 404
   curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/         # 404
   ```

2. WebSocket 升级必须用 HTTP/1.1（`--http1.1`）：

   ```
   curl -si --http1.1 --max-time 3 -o /tmp/out.txt \
     -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
     -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
     'https://bridge.example.org/ws?p=993&h=nine.testrun.org'; head -1 /tmp/out.txt
   ```

   `HTTP/1.1 101 Switching Protocols` 表示 Worker 连上了邮件服务器；`502` 表示没连上；`404` 表示被拒绝（打开 `DEBUG` 看原因）。

3. 运行本地程序，检查整条路径：

   ```
   ./wsbridge-linux-x64 --url wss://bridge.example.org/ws --port 1080 -v
   curl -v --socks5-hostname 127.0.0.1:1080 --max-time 10 imaps://nine.testrun.org/
   ```

   应该能看到 TLS 握手和服务器问候；之后登录失败是正常的。

4. 在 Delta Chat 里添加代理 `socks5://127.0.0.1:1080`（设置 -> 高级 -> 代理）。

## 6. 排错

| 看到的现象 | 含义 |
|---|---|
| `bridge refused the upgrade: ... 404` | 被 Worker 拒绝，或者 `_worker.js` 根本没部署上（只是普通的 404 页面）。检查文件是否在目录顶层、是否部署到了生产环境，并打开 `DEBUG`。 |
| `... 400 ... worker: token mismatch` | Cloudflare 上设置了 `TOKEN`：删掉它，或者客户端加 `--token`。 |
| `... worker: no relay id` / `unknown id` / `id revoked` | 设置了 `RELAYS`：删掉它，或者客户端带上有效的 `--relay`。 |
| `... worker: host not allowed` | 这个名字不在 `ALLOWED_HOSTS` 里。 |
| `... worker: port not allowed` | 这个端口不在 `ALLOWED_PORTS` 里。 |
| `... 502 bad gateway` | Worker 连不上目标：名字解析不了、端口没开、目标开了 Cloudflare 代理，或者是被禁止的地址（25 端口、localhost、内网）。 |
| Delta Chat 提示 "connection not allowed by ruleset" | 由本地的 `wsbridge` 给出：这个端口不在 `--ports` 里。 |
| Cloudflare 1027 错误 | 免费套餐的每日请求数用完了。 |
| Cloudflare 1102 错误 | CPU 或内存超限，可以考虑付费套餐。 |
| 改了变量没有效果 | 重新部署；确认改的是 *Production*。 |

## 7. 可以做的修改（自建）

**限制谁、能连什么。**
- `ALLOWED_HOSTS=你的relay域名`：把 Worker 限制成只能连你自己的服务器。Delta Chat 的一个账号可以有多个 relay，
  都要列进去；添加新 relay 之前要先把它的名字加进来。条目可以是完整名字或 `*.后缀`。
- relay 都加好以后，从 `ALLOWED_PORTS` 里去掉 `443`。
- `TOKEN`：一个共享的密码；改掉它可以立刻让旧客户端失效。

**每个人一个可以单独吊销的 id。** 设置 `RELAYS`（id 写成 `"0x..."` 字符串，先匹配到的范围生效），
给每个人一个随机的长单个 id（`openssl rand -hex 4`）。像 `0x1000`-`0x1fff` 这样的范围可以被猜出来，只能和 `TOKEN` 一起用。

```
{"ranges":[
  {"from":"0x0a6a9788","to":"0x0a6a9788","hosts":["nine.testrun.org"]},
  {"from":"0x5c1de4b7","to":"0x5c1de4b7","hosts":{"chat.example.org":"203.0.113.5"}}
],"revoked":[]}
```

`hosts` 写成列表：这些名字被允许，Worker 连名字本身。写成对象：允许的名字 -> 实际连接的地址（比如 IP，这样 Worker
不需要解析 relay 的名字）。`"host"` 表示总是连这一个地址，忽略 `h`。id 泄露了，删掉那一行或加进 `revoked` 即可。

**为自己运营的 relay 使用。** 如果 relay 是你自己的：它的域名保持灰云，993/465/587 对 Cloudflare 可达，
用 `hosts` 把名字映射到服务器 IP。25 端口保持直连（其他邮件服务器不经过 Cloudflare 连你的 relay）。

**限制滥用和费用。** 在自己的域名上加 WAF 的速率限制规则（Security -> WAF）；付费套餐可以设置 Workers 花费上限。
在 Workers & Pages -> 项目 -> Metrics 里查看用量。

**改路径。** `/ws` 只是个路径；想换的话，同时改 `_worker.js` 里的 `/ws` 匹配和客户端的 URL。它不是秘密，
需要保密请用 `TOKEN` 或 id。

**完全不用 Cloudflare。** Worker 是个很小的程序，下面的协议简单到可以在自己的服务器上实现（放在 nginx 后面，
或任何能透传 WebSocket 的 CDN 后面），现有的 `wsbridge` 客户端不用改就能连。

**客户端**（`wsbridge`）：`--sni HOST` 强制指定作为 `h=` 发送的主机名，`--ports` 修改允许的目标端口，`--buffer` 修改缓冲区大小，
Linux 版有 `--listen ADDR`。Android 和 iOS 版固定使用 `127.0.0.1`。

## 8. 协议

```
GET /ws?p=<端口>&h=<主机名>[&k=<token>][&relay=<id>] HTTP/1.1      （Upgrade: websocket，RFC 6455）
101 Switching Protocols
```

- 双向的二进制消息承载字节流；服务器向 `h:p` 建立 TCP 连接并双向复制。
- 客户端发来的文本消息 `ping` 用文本消息 `pong` 回复，不转发。客户端大约每 25 秒发一次。
- 任一方关闭，另一方也关闭。不是 `101` 的响应都表示被拒绝。
- 客户端消息按 RFC 6455 的要求带掩码；Worker 每条消息最多发 64 KiB。

## 9. 更新与删除

更新：把新的 `_worker.js` 放进目录，再执行一遍部署命令。删除：在控制台删除 Pages 项目（或 `npx wrangler pages project delete wsbridge`）。
