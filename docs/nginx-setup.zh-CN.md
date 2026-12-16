# 用 nginx 自建桥（不用 Cloudflare）

```
Delta Chat --socks5--> wsbridge（127.0.0.1，在你自己的设备上） --wss--> nginx（TLS，你的域名）
                                                                         |  127.0.0.1 上的普通 HTTP
                                                                    wsbridge-server --TCP--> 邮件 relay
      \_____ Delta Chat 与 relay 之间的 TLS 是端到端的，nginx 和桥只看得到加密后的字节 _____/
```

nginx 能转发 WebSocket，但不能把它还原成普通的 TCP 连接，所以中间需要一个小程序来做这件事：`wsbridge-server`
（放在 `server/` 里，几百行 Rust）。它说的协议和 Cloudflare Worker 完全一样，所以手机版和 Linux 版的 `wsbridge`
不用改。nginx 负责 TLS、你的域名，以及在其他所有路径上显示一个普通网站。

## 1. 需要什么

- 一台有公网 IP 的服务器（VPS），以及一个 A/AAAA 记录指向它的域名。
- nginx 和 TLS 证书（Let's Encrypt 即可），开放 80 和 443 端口。
- `wsbridge-server` 程序（第 2 节）。

和 Cloudflare 相比的取舍：网络观察者能看到服务器的 IP，所以封锁方可以像封 relay 的 IP 一样封它。好处是完全由你控制：
没有第三方关于代理的服务条款，域名和 IP 都可以换，前面还可以放任何支持 WebSocket 的 CDN。

## 2. 安装桥

从 CI 产物里下载 `wsbridge-server-linux-x64`（需要 glibc 2.34 以上：Ubuntu 22.04+、Debian 12+），或者自己编译：

```
cargo build --release -p wsbridge-server
sudo install -m 755 target/release/wsbridge-server /usr/local/bin/wsbridge-server
```

必须先指定允许连哪些主机，否则它拒绝启动：

```
# 一个公共 relay
wsbridge-server --allow-hosts nine.testrun.org --listen 127.0.0.1:8080

# 同一台机器上你自己的 relay（把名字映射到回环地址）
wsbridge-server --map chat.example.org=127.0.0.1 --listen 127.0.0.1:8080

# 多个名字、通配符、token
wsbridge-server --allow-hosts nine.testrun.org,*.example.org --token SECRET --listen 127.0.0.1:8080
```

| 选项 | 含义 |
|---|---|
| `--allow-hosts LIST` | 允许连接的名字：完整名字、`*.后缀` 或 `*`。只靠通配符匹配到的名字，永远不会连到内网、回环和链路本地地址。 |
| `--map NAME=ADDR` | 客户端请求 `NAME` 时连接 `ADDR`；这个名字自动被允许，并且可以指向本机。 |
| `--allow-any` | 等同于 `--allow-hosts '*'`。这会让它变成邮件端口的通用中转，只在你不介意被滥用的服务器上使用。 |
| `--ports LIST` | 目标端口，默认 `143,443,465,587,993`。relay 都加好以后可以去掉 `443`。 |
| `--listen ADDR:PORT` | nginx 连接的地址，默认 `127.0.0.1:8080`。要保持在回环地址上：这个端口没有 TLS。 |
| `--token TOKEN` | 客户端必须带 `k=<TOKEN>`（`wsbridge` 的 `--token`）。 |
| `--path PATH` | 端点路径，默认 `/ws`。 |
| `--max-conns N` | 同时打开的隧道数，默认 256。 |
| `-v` | 把 `open`/`close` 日志（只有主机和端口，没有客户端地址）输出到标准错误。 |

作为服务运行：`docs/wsbridge-server.service` 是带加固选项的 systemd 服务文件（在构建沙箱里没有测试，因为那里没有 systemd）。
复制到 `/etc/systemd/system/`，修改 `ExecStart` 一行，然后 `sudo systemctl enable --now wsbridge-server`。
日志：`journalctl -u wsbridge-server`（调试时加上 `-v`）。

## 3. nginx 和证书

1. 在 `/var/www/bridge/index.html` 放一个真实的页面；除了 `/ws` 以外的所有路径都显示它。
2. 把 `docs/nginx-wsbridge.conf` 安装成 `/etc/nginx/conf.d/wsbridge.conf`，把 `bridge.example.org` 换成你的域名。
3. 先拿证书，因为 443 的配置块引用了它。先只启用 80 端口的块（把 443 的块注释掉），重载 nginx，然后：

   ```
   sudo mkdir -p /var/www/letsencrypt
   sudo certbot certonly --webroot -w /var/www/letsencrypt -d bridge.example.org
   ```

   再启用 443 的块，检查并重载：`sudo nginx -t && sudo systemctl reload nginx`。
   （这是 certbot 的标准流程，没有在构建沙箱里运行过。）

关键配置项的作用：

| 配置 | 原因 |
|---|---|
| `proxy_http_version 1.1` 加两行 `proxy_set_header` | 少了它们升级头会被丢掉，桥会返回 404。 |
| `proxy_buffering off`、`proxy_request_buffering off` | 字节必须立刻双向流动。 |
| `proxy_read_timeout 3600s` | nginx 默认 60 秒。客户端每 25 秒发一次 ping，所以默认值也能用（已测试），这里只是留余量。 |
| `access_log off` | 查询字符串里有目标主机（以及 token），默认的访问日志会把它记下来。 |
| `limit_conn` | 每个客户端地址最多 20 条隧道。 |
| `location = /ws` | 精确匹配；其他路径都是普通网站。 |

一台机器上有多个域名或服务：每个名字写一个 `server` 块，nginx 根据 TLS 的服务器名选择。

## 4. 测试

```
# 网站看起来正常
curl -s https://bridge.example.org/ | head -c 100
# 没有升级头的 /ws 看起来像不存在的页面
curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/ws          # 404
# 真正的升级请求（必须用 HTTP/1.1）
curl -si --http1.1 --max-time 3 -o /tmp/out.txt \
  -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
  -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
  'https://bridge.example.org/ws?p=993&h=nine.testrun.org'; head -1 /tmp/out.txt   # 101
```

然后在你的设备上：

```
./wsbridge-linux-x64 --url wss://bridge.example.org/ws --port 1080 -v
curl -v --socks5-hostname 127.0.0.1:1080 --max-time 10 imaps://nine.testrun.org/
```

再在 Delta Chat 里添加 `socks5://127.0.0.1:1080`。手机版里把 URL 填成 `wss://bridge.example.org/ws`。

## 5. 排错

| 看到的现象 | 含义 |
|---|---|
| `bridge refused the upgrade: ... 404` | 桥拒绝了请求。用 `wsbridge-server -v` 启动，它会记录原因（`host ... not allowed`、`port ... not allowed`、`token mismatch`、`not a WebSocket upgrade`）。 |
| `... 404` 但桥的日志里什么都没有 | 请求没有到达桥：`server` 块或 `location` 不对，或者后端没运行（那种情况 nginx 会返回 502）。 |
| `... 502 Bad Gateway`，带一个 HTML 页面 | nginx 连不上 `127.0.0.1:8080`：服务没起来，或监听在别处。 |
| `... 502 Bad Gateway`，响应体为空 | 桥连不上目标（名字解析不了、端口没开、被防火墙拦住），日志里有原因。 |
| `... 503` | 达到了 `--max-conns`。 |
| `... 504` / 连接中断 | 客户端和 nginx 之间有代理或防火墙超时；检查 `proxy_read_timeout` 和前面的 CDN。 |
| Delta Chat 提示 "connection not allowed by ruleset" | 由本地的 `wsbridge` 给出：这个端口不在它的 `--ports` 里。 |

## 6. 可以做的修改

- **更严格的规则。** `--allow-hosts` 里只写你自己的 relay；在 Delta Chat 里添加新 relay 之前，先把它的名字加进来
  （Delta Chat 会访问它的 HTTPS 端口，所以在那之前保留 `443`）。再加 `--token`，改掉它可以把旧客户端挡在外面。
- **换路径。** `--path /xyz`，加上 nginx 里的 `location = /xyz`，再加上客户端的 URL。路径不是秘密。
- **自己的 relay 在同一台服务器上。** `--map chat.example.org=127.0.0.1`；relay 对 Delta Chat 和证书来说仍用它自己的名字。
- **多个域名。** 把更多名字指向同一台服务器（每个名字一个 `server` 块和证书）。其中一个被封了，就把客户端里的 URL 换成另一个，桥不用动。
- **前面放 CDN。** 任何支持 WebSocket 的 CDN 都可以，让它回源到 nginx。用 Cloudflare 的话就是 Worker 教程里
  说的那种服务，适用同样的服务条款。
- **更严的限制。** `limit_req`、只放行 80/443 的防火墙、服务文件里的 `MemoryMax`。桥在 nginx 后面看不到客户端地址；
  nginx 知道，但按上面的配置不会记录 `/ws`。
- **其他实现。** 协议写在 `docs/cloudflare-setup.zh-CN.md` 的第 8 节。

## 7. 更新与删除

更新：替换程序，然后 `sudo systemctl restart wsbridge-server`。删除：`systemctl disable --now wsbridge-server`，
删除服务文件、程序和 nginx 配置文件，重载 nginx。
