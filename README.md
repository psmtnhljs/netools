# netools

把 **ping / tcping / fping / curl / iperf3** 放进一个小窗口的网络检测工具，支持 Windows 和 Linux。用 Rust 编写，单个可执行文件，不需要另外安装这些命令。

*English summary [below](#english).*

最初是为了解决一个小麻烦：服务器用 nginx 转发 API 请求，时间一长就忘了 `proxy_pass` 的端口对不对。现在把配置粘贴进来，一眼就能看到哪个端口不通。

![端口检测](docs/tcping.png)

## 功能

| 工具 | 能做什么 |
| --- | --- |
| **tcping** | 单个端口：填主机和端口，像 ping 一样持续检测，显示延迟、丢包、抖动和实时柱状图。批量检测：支持 `主机:80,443,8000-8010`、网址，也可以直接粘贴整段 nginx 配置。两种方式都能区分开放、拒绝连接和超时 |
| **ping** | 延迟、丢包、抖动和实时柱状图，支持 IPv4 / IPv6 |
| **fping** | 同时 ping 多台主机，支持网段 `192.168.1.0/24` 和范围 `10.0.0.1-50` |
| **curl** | 发送 HTTP 请求，显示 DNS / TCP / TLS / 等待 / 下载各阶段耗时，遇到 502 / 503 / 504 会提示常见原因，可复制成 curl 命令 |
| **iperf3** | 连接标准的 `iperf3 -s` 服务器测速，支持 TCP / UDP、上传 / 下载、多连接 |

![单个端口](docs/tcping-one.png)

![curl](docs/curl.png)

界面支持中文和英文、浅色和深色。

## 下载

- 正式版本在 [Releases](../../releases)。如果那里还是空的，请用下面的编译结果。
- 每次提交的编译结果在 [Actions](../../actions)：打开最近一次成功的运行，在页面底部的 Artifacts 下载（需要登录 GitHub）。

Linux 解压后运行：

```sh
tar -xzf netools-linux-x86_64.tar.gz
./netools/netools
```

需要 glibc 2.35 或更新的桌面系统（Ubuntu 22.04、Debian 12 及以后）。

Windows 版没有代码签名，首次运行时 SmartScreen 可能会提示，点“更多信息 → 仍要运行”。

## 使用提示

- **127.0.0.1 指的是运行本软件的电脑。** nginx 配置里的 `proxy_pass http://127.0.0.1:3000` 要在服务器本机上才能测到；从外面测，请换成服务器的 IP，并确认该端口对外开放。
- **“拒绝连接”和“超时”不一样。** 拒绝连接说明主机在线，但这个端口没有程序监听，多半是端口写错或服务没启动。超时通常是防火墙拦截了，或主机不在线。
- **curl 的“改连到”** 相当于 `curl --connect-to`：域名和证书校验不变，但把请求发到指定的 `IP:端口`，适合绕过 CDN 或 DNS 直接测试某一台后端。
- **Linux 上 ping 没有权限时**，软件会自动改用系统的 `ping` 命令。想让它直接发送，可以执行：
  `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`
- **nginx 配置里的变量**：`proxy_pass http://127.0.0.1:3000$request_uri` 能正常识别；`http://$backend` 这种地址本身由变量决定的无法检测，会在结果上方列出来。
- **输入的内容会保存在本机**，方便下次使用；curl 的请求头、正文，以及网址里的用户名、密码和 `?` 后面的参数除外，它们不会写入磁盘。
- 请只检测你自己的或获得授权的主机。

## 自己编译

需要 [Rust](https://rustup.rs) 1.95 或更新版本、C 编译器和 Perl（用来编译内置的 OpenSSL，仅 Linux 需要）。

```sh
cargo build --release
```

发布新版本：修改 `Cargo.toml` 里的 `version` 并提交，然后推送一个标签，GitHub Actions 会自动编译并创建 Release。

```sh
git tag v0.1.0
git push origin v0.1.0
```

## English

A small desktop app that bundles **ping, tcping, fping, curl and iperf3** for Windows and Linux. It is written in Rust, ships as a single executable, and needs none of those commands installed. Switch the interface to English with the button at the bottom left.

- **tcping** probes one host and port continuously, like ping, or checks many ports at once, and tells open, refused and timed out apart. For many ports, paste `host:80,443,8000-8010`, URLs, or a whole nginx config: the `proxy_pass` and `upstream` addresses are picked out for you.
- **ping / fping** show latency, loss and jitter for one host or a whole network (`192.168.1.0/24`).
- **curl** sends requests through a bundled libcurl, with a DNS / TCP / TLS / wait / download breakdown.
- **iperf3** is a client for any stock `iperf3 -s` server: TCP or UDP, upload or download, several streams.

Get it from [Releases](../../releases) (while that is empty, from the artifacts of the latest run in [Actions](../../actions)), or build it with `cargo build --release`.

## 许可证 / License

[MIT](LICENSE)。内置字体 Noto Sans CJK SC（子集）使用 [SIL Open Font License 1.1](assets/NotoSansSC-LICENSE.txt)。
The bundled font, a subset of Noto Sans CJK SC, is under the SIL Open Font License 1.1.
