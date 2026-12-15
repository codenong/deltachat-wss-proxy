# Forum post (English) - copy the text between the lines

Title: WsBridge - local SOCKS5 proxy that carries Delta Chat over wss:// (e.g. through a Cloudflare Worker), no changes to Delta Chat

------------------------------------------------------------

Hi all,

In some networks the IPs and ports of chatmail relays get blocked. A relay has to be public, so adding more relays is a game the blocker wins. This follows the idea from the thread "Keeping chatmail relays reachable when they are blocked", and the feedback there that such a layer belongs outside of Delta Chat: a replaceable entry point between the client and the relay.

WsBridge is a small program that listens on 127.0.0.1 as a SOCKS5 proxy. In Delta Chat you only add the proxy socks5://127.0.0.1:1080. Every connection is wrapped in a WebSocket over TLS to a tiny bridge, which opens the TCP connection to the relay. The bridge I use is a Cloudflare Worker of about 150 lines of JavaScript. The TLS session between Delta Chat and the relay stays end-to-end, so the bridge only sees encrypted bytes. To a network observer it looks like HTTPS to an ordinary CDN-hosted site.

What exists: a Linux x64 command line program, an Android app (runs the same program as a foreground service), and an iOS app (unsigned IPA from CI for self-signing; it keeps itself alive with silent audio, so it is not App Store material). The mobile apps only ever listen on loopback; the Linux build also has a --listen option. The bridge needs no configuration. Optional: a host allow list, a shared token, or revocable per-user ids. The protocol is a single WebSocket request, documented in the repo, so other bridges (other CDNs, your own server) are easy to write.

Status: [FILL IN what you really tested, for example: "tested with Delta Chat desktop on Linux against my own relay; Android and iOS apps build in CI but are only lightly tested"].

Limits and honest warnings:
- Cloudflare's terms do not allow using its services to run a VPN or similar proxy service. Use it for yourself and people you know, restrict it to your own relay with the allow list, and expect that Cloudflare could suspend the account.
- This moves the target of blocking from the relay's IP to a CDN domain. It helps until that domain is blocked too; use your own domain and be ready to change it.
- Calls (UDP) do not go through the proxy. The proxy listens without authentication, so keep it on loopback.
- The code is new and not audited.

Source (MIT), with a step-by-step Cloudflare guide in English and Chinese: https://github.com/codenong/deltachat-wss-proxy

I would like feedback, especially from people in networks with blocking: which paths work for you, and whether you see a better shape for this.

------------------------------------------------------------

# 中文对照（仅供你核对，不要贴到论坛）

标题：WsBridge——把 Delta Chat 的流量经 wss://（例如 Cloudflare Worker）转发的本地 SOCKS5 代理，不需要改动 Delta Chat

大家好，

在某些网络里，chatmail relay 的 IP 和端口会被封。relay 必须是公开的，所以一味增加 relay 是封锁方占优的游戏。这个想法来自"Keeping chatmail relays reachable when they are blocked"那个帖子，以及帖子里"这类层应该放在 Delta Chat 之外"的意见：在客户端和 relay 之间放一个可替换的入口。

WsBridge 是一个小程序，作为 SOCKS5 代理监听在 127.0.0.1。在 Delta Chat 里只需添加代理 socks5://127.0.0.1:1080。每条连接被包进一个基于 TLS 的 WebSocket，发往一个很小的桥，由桥向 relay 打开 TCP 连接。我用的桥是一个约 150 行 JavaScript 的 Cloudflare Worker。Delta Chat 与 relay 之间的 TLS 仍是端到端的，桥只能看到加密后的字节。对网络观察者来说，它就像访问一个普通的 CDN 站点的 HTTPS。

目前有：Linux x64 命令行程序；Android 应用（以前台服务运行同一个程序）；iOS 应用（CI 产出的未签名 IPA，需要自己签名；靠静音音频保活，所以不适合上架 App Store）。手机版只会监听回环地址，Linux 版另有 --listen 选项。桥不需要任何配置，可选：主机白名单、共享 token，或可单独吊销的用户 id。协议就是一次 WebSocket 请求，仓库里有文档，所以其他的桥（别的 CDN、自己的服务器）很容易实现。

状态：[填写你真正测过的内容]。

限制和坦白的提醒：
- Cloudflare 的条款不允许用它的服务来运营 VPN 或类似的代理服务。请只给自己和认识的人用，用白名单限制到你自己的 relay，并预期 Cloudflare 可能暂停账号。
- 这只是把被封锁的目标从 relay 的 IP 换成了 CDN 的域名。在这个域名也被封之前有效；请用自己的域名，并准备好随时更换。
- 通话（UDP）不会走代理。代理没有认证，所以要保持只监听回环地址。
- 代码很新，没有经过审计。

源码（MIT），附有中英文的 Cloudflare 分步教程：（仓库地址）

希望得到反馈，尤其是处于封锁网络里的用户：哪些路径对你有效，以及你是否觉得有更好的形态。
