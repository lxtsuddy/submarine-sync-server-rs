# 第三期設計：部署

日期：2026-12-03
參考實作：`/home/suddy/submarine-sync-server`，commit `8fcd6f5`（下文的 `Dockerfile`、`docker/…`、`install.sh`、`submarine-sync`、`tests/docker/…` 等路徑，沒特別說明時指 PHP repo 的檔案；標了「本 repo」的是 Rust repo 的路徑）
前幾期：`docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`、`docs/superpowers/specs/2026-12-03-phase2-admin-panel-design.md`、`docs/superpowers/phase1-followups.md`

## 目標與範圍

把 PHP repo 的部署部分改成使用 Rust 執行檔，使用方式和行為維持 1:1。照 PHP 版 README 部署過的人，換成 Rust 版時不用學新流程；同一個資料庫、同一份 `.env`、同一份備份，兩邊都能用。

要對應的 PHP 檔案：`Dockerfile`、`docker/entrypoint.sh`、`docker/apache.conf`、`docker/security.conf`、`docker/php.ini`、`docker-compose.yml`、`Caddyfile`、`.env.example`、`setup.sh`、`install.sh`、`submarine-sync`、`deploy/systemd/submarine-sync-backup.{service,timer}`、`tests/docker/{e2e.sh,Caddyfile.test,https-test.yml}`、`README.md`、`SECURITY.md`、`LICENSE`、`.dockerignore`、`.gitattributes`、`.gitignore`。

不在範圍內：`public/`、`.htaccess`、`config.example.php`（PHP 和 Apache 專用；Rust 版已有 `config.example.toml`）。

本期新增、PHP 版沒有的部分：Kubernetes manifests（kustomize）、不用 Docker 時的 systemd unit、GitHub Actions 的 CI 和 release、`submarine-sync` 腳本的自動測試、k8s 的 e2e。

### 本期的規格決定

1. **發佈來源**：程式碼放在 `https://github.com/lxtsuddy/submarine-sync-server-rs`（主 branch `master`）。映像由 CI 預先 build 好，推到 `ghcr.io/lxtsuddy/submarine-sync-server-rs`，有 amd64 和 arm64。安裝和更新時 pull 映像；pull 不到才在本機 build。版本 tag 格式是 `vX.Y.Z`，從 `v1.0.0` 開始；`Cargo.toml` 的 version 跟著 tag 走。
2. **admin 密碼雜湊**：`submarine-sync admin-password` 不再用 `php -r password_hash`，改成把密碼經 stdin 送兩次給 `submarine-sync-server admin hash-password`，再從輸出取出 `SUBMARINE_ADMIN_PASSWORD_HASH='…'` 那一行裡的雜湊。`ask()` 在 stdin 不是終端機時讀一行，只去掉 `\r\n`；兩邊的長度規則都是 12 字元以上。**不新增**刻意不同之處。
3. **access log**：`serve` 照 Apache 的格式，把 access log 寫到 stdout，永遠開著，不提供設定。這是**刻意不同之處第 6 項**（見第 2 節）。
4. **Apache 的 `Timeout 60`**：補上。等 header 最多 60 秒（keep-alive 閒置也算在內）；讀 body 時連續 60 秒沒收到資料就斷線。寫死，不提供設定。只開 HTTP/1.1。這些是對應 Apache 的行為，不算刻意不同之處。
5. **DB pool**：維持 32 條連線、借連線最多等 5 秒，不加設定。寫在 README 的 Limits。
6. **README 的「Install on PHP hosting without Docker」**：改成「Run without Docker」，並在 repo 裡附上 systemd unit 檔。
7. **Kubernetes**：純 YAML 加 kustomize。預設用外部資料庫，另外提供可選的 MariaDB StatefulSet component。在 kind 上跑 e2e 驗證。
8. **LICENSE** 保留 `Copyright (c) 2026 Sina Xhpm`，再加一行 `Copyright (c) 2026 lxtsuddy`。**SECURITY.md** 改成請人用 GitHub 的私密回報（Security → Report a vulnerability），不放信箱。

### 刻意不同之處（更新後的完整清單）

第一期 spec 的 1–5 項不變，第 4 項補一句，並新增第 6 項：

4. **新增 `listen` 設定**（env 名稱 `SUBMARINE_LISTEN`，預設 `0.0.0.0:8080`）。PHP 版由 Apache 負責監聽，所以沒有這個設定。在 Docker 映像裡，如果 `SUBMARINE_LISTEN` 沒設、而且容器有 IPv6（`/proc/net/if_inet6` 存在），entrypoint 會把它設成 `[::]:8080`，對應 Apache `Listen 8080` 的雙棧行為。
6. **`serve` 自己寫 access log**。PHP 版的 access log 由 Apache 寫（`docker/apache.conf`）；Rust 沒有 Apache，所以由 `serve` 寫到 stdout，格式相同（見第 2 節）。不用 Docker 時也會寫。

本 repo 的 `CLAUDE.md`「Decided deviations」目前缺了 `listen` 那一項；本期補上第 4 項和第 6 項，並把編號和 spec 對齊。

## 第 1 節：映像、entrypoint、compose

### Dockerfile（本 repo 根目錄）

multi-stage build，同一份檔案在本機 `docker compose build` 和 CI 的 `docker buildx build --platform linux/amd64,linux/arm64` 都能用。

- **builder**：`FROM --platform=$BUILDPLATFORM rust:1.97-trixie`。依 `TARGETARCH` 決定 Rust target（`x86_64-unknown-linux-gnu` / `aarch64-unknown-linux-gnu`），跨架構時裝 `gcc-aarch64-linux-gnu`（`ring` 需要 C 編譯器）和 `libc6-dev-arm64-cross`，再設定好 linker。
  - 依賴快取：先只複製 `Cargo.toml`、`Cargo.lock`，用一個空的 `src/main.rs` 和 `src/lib.rs` 把依賴編好，再複製 `src/` 和 `schema.sql`（`migrate.rs` 用 `include_str!` 讀它），編譯 `--release --locked`。
- **執行層**：`FROM debian:trixie-slim`。
  - 只裝 `curl`（給 HEALTHCHECK 用），裝完清掉 apt lists。TLS 根憑證不用另外裝，因為 SMTP 的 TLS 用 `webpki-roots`。
  - 執行檔放在 `/usr/local/bin/submarine-sync-server`（mode 0755，owner root），entrypoint 放在 `/usr/local/bin/submarine-entrypoint`（0755）。
  - `LABEL` 和 PHP 版一樣，但 `org.opencontainers.image.source="https://github.com/lxtsuddy/submarine-sync-server-rs"`。
  - `ENV SUBMARINE_IN_DOCKER=1`，**只設在執行層**；builder 沒有這個 ENV，所以就算在 builder 裡跑 `cargo test`，`util::tests::the_gateway_rule_is_only_for_the_docker_image` 也不會失敗。測試不在映像裡跑。
  - `USER www-data`（uid 33，`debian:trixie-slim` 本來就有）、`EXPOSE 8080`、`WORKDIR /`。
  - `HEALTHCHECK` 和 PHP 版**逐字相同**（`--interval=30s --timeout=5s --start-period=90s --retries=3`，`curl -fsS` 加上去掉尾端 `/` 和空白的 `SUBMARINE_BASE_PATH`）。
  - `ENTRYPOINT ["submarine-entrypoint"]`、`CMD ["submarine-sync-server", "serve"]`。
- 設定檔：容器裡的預設設定檔路徑是 `/usr/local/bin/config.toml`，不存在就跳過，所以設定全部靠環境變數。要掛載設定檔的人設 `SUBMARINE_CONFIG_FILE`（README 會寫）。

### docker/entrypoint.sh

```sh
#!/bin/sh
# 說明照 PHP 版，改寫成 Rust 的指令
set -e
if [ "$1" = "submarine-sync-server" ] && [ "$2" = "serve" ]; then
    if [ -z "${SUBMARINE_LISTEN:-}" ] && [ -e /proc/net/if_inet6 ]; then
        export SUBMARINE_LISTEN='[::]:8080'
    fi
    submarine-sync-server migrate --wait=90
fi
exec "$@"
```

只有 `serve` 會先跑 migrate；其他指令（`cron --loop`、`admin …`）照原樣執行。所以 `submarine-sync check` 在 server 起不來時用的 `dc run --rm -T --no-deps app submarine-sync-server admin check`，不會去等資料庫。

### docker-compose.yml

照 PHP 版逐行照抄，只改這些：

- app：`image: ${SUBMARINE_IMAGE:-ghcr.io/lxtsuddy/submarine-sync-server-rs:1.0.0}`，保留 `build: .`。版本字串在 release 時和 `Cargo.toml` 一起改（第 6 節的一致性檢查）。本期就把 `Cargo.toml` 的 version 從 `0.1.0` 改成 `1.0.0`，否則測試 A 的版本一致檢查會失敗。
- 實作時要實際確認：映像不在本機時，`docker compose up -d` 對同時有 `image` 和 `build` 的 service 是 pull 還是 build。結果決定 README「Install by hand」要不要先寫 `docker compose pull`，以及 cron 的 `pull_policy: never  # built by the app service` 註解要怎麼改（例如改成「the app service's image」）。`install.sh` 和 `update` 走 `image_get`，不受影響。
- 本機 build 需要 BuildKit（`FROM --platform=$BUILDPLATFORM`）。Docker 23 以後預設就是 BuildKit；install.sh 退回 `docker.io` 套件時也會裝 `docker-buildx`。README 描述本機 build 的地方要寫這個需求。
- app：tmpfs 只留 `/tmp`（拿掉 `/var/run/apache2`、`/var/lock/apache2`）。
- app：加 `stop_grace_period: 35s`。`serve` 收到 SIGTERM 後最多花 30 秒收尾，compose 預設 10 秒就 SIGKILL。
- cron：`command: ["submarine-sync-server", "cron", "--loop"]`。
- 註解照抄；只有提到 PHP 或 Apache 的地方改成 Rust 的說法（例如 cron 那段的 `php bin/cron.php`）。
- 環境變數清單、預設值、`db`、`caddy`、網路、volume、logging 全部不變。`.env` 兩邊通用；compose 不傳 `SUBMARINE_LISTEN`。

### Caddyfile、.dockerignore

- `Caddyfile` 照抄。
- `.dockerignore`：排除 `.git`、`.gitignore`、`.gitattributes`、`.env`、`.env.*`（保留 `!.env.example`）、`config.toml`、`target`、`tests`、`docs`、`deploy`、`scripts`、`.github`、`.claude`、`.superpowers`、`docker-compose.yml`、`Caddyfile`、`setup.sh`、`install.sh`、`submarine-sync`、`.submarine-sync.lock`、`*.md`。

### 程式碼：`cron --loop` 處理 SIGTERM

`cron --loop` 在容器裡是 PID 1，PID 1 預設會忽略 SIGTERM，所以 `docker stop` 要等 10 秒才 SIGKILL（PHP 版也是這樣）。改成：在兩次清理之間的 `sleep` 同時等 SIGTERM 或 Ctrl-C，收到就 exit 0；正在跑的清理會跑完才檢查。輸出文字不變。

## 第 2 節：`serve` 的改動（access log 和逾時）

路由、pipeline、handler 都不動。改的是 `src/cli/serve.rs`，加上一個新模組 `src/http/conn.rs`（本 repo）。

### 自己的 accept loop

取代 `axum::serve`：

- `TcpListener::accept` 迴圈，每條連線用 `hyper_util::server::conn::auto::Builder`，**只開 HTTP/1**（`http1_only()`），對應 Apache 沒開 mod_http2 的情況。目前 axum 預設接受的 h2c 就不再支援。
- `http1().timer(TokioTimer)` 加上 `header_read_timeout(60s)`：涵蓋第一個請求的 header，以及 keep-alive 之間的閒置。逾時就直接關連線。
- body 逾時：把 `Incoming` 包成一個 body，每次 `poll_frame` 都有 60 秒期限，期限從上一個 frame（或請求開始）算起；逾時就回傳錯誤，handler 讀 body 會失敗，走既有的錯誤路徑。用 `Request::map` 在交給 router 之前包好。
- 每條連線把對方位址放進 request extensions 的 `ConnectInfo<SocketAddr>`，跟 `into_make_service_with_connect_info` 的效果一樣，`clientIp` 不受影響。
- 在 `[::]` 上監聽時，IPv4 的連線會以 `::ffff:a.b.c.d` 出現。`pipeline.rs` 的 `handle` 本來就先把它還原成 IPv4，才交給 `clientIp`、`rateKeyIp`、trusted proxy 和面板的規則，跟 Apache 給 PHP 的 `REMOTE_ADDR` 一樣；access log 的 `%a` 用同樣的還原。整合測試要在 `[::]` 上開 server，用 IPv4 連進來，確認限速的 bucket 是 IPv4 位址（不是 `::ffff:0:0/64`）。
- 收尾：SIGTERM 或 Ctrl-C 之後停止 accept，用 `hyper_util::server::graceful::GracefulShutdown` 通知連線收尾。進行中的請求和 spawn 出去的工作（`state.tasks`）共用 30 秒，跟現在一樣。
- `hyper`、`hyper-util` 本來就在 Cargo.lock 裡（axum 的依賴），改成直接依賴，版本相同，並開需要的 feature（`server`、`http1`、`tokio`、`server-graceful`、`server-auto`）。
- 逾時值放在一個結構裡，`serve` 寫死 60 秒，測試可以注入短的值。

### access log（刻意不同之處第 6 項）

格式照 Apache 的 `LogFormat "%a %t \"%m %U %H\" %>s %B %Dus"`，一個請求一行，寫到 **stdout**（錯誤 log 仍寫 stderr，前綴 `[submarine]`）：

| 欄位 | 內容 |
|---|---|
| `%a` | TCP 連線對方的 IP，不帶 port。IPv4-mapped IPv6（`::ffff:1.2.3.4`）還原成 `1.2.3.4`，跟 Apache 一樣。不經過 trusted proxy 解析，所以在 Caddy 後面看到的是 Caddy 的位址（跟 PHP 映像相同）。 |
| `%t` | `[03/Dec/2026:14:25:00 +0000]`，用 UTC。 |
| `%m` | method。 |
| `%U` | 路徑，不含 query string。照 Apache 2.4 的 `log_request_uri`：先百分比解碼（`r->uri`），再套 `ap_escape_logitem`：`\b` `\n` `\r` `\t` `\v` 寫成反斜線加字母，`\` 和 `"` 前面加反斜線，其他控制字元、0x7f 和 0x80 以上的位元組寫成 `\xhh`（小寫十六進位），可印出的 ASCII（含空白）照原樣。所以 log 行裡不會出現換行，也不會有沒跳脫的引號。`%m`、`%H` 也套同樣的跳脫。 |
| `%H` | `HTTP/1.1` 或 `HTTP/1.0`。 |
| `%>s` | 最終狀態碼。 |
| `%B` | 送出的 response body 位元組數（gzip 後的大小），沒有 body 就寫 `0`（Apache 的 `log_bytes_sent`）。 |
| `%D` | 從收到請求到 body 送完或被 drop 的微秒數，後面接著字面上的 `us`。 |

實作：在 router 最外層包一個 layer（在全域限速和路由之前），記下開始時間、method、路徑、版本、對方位址，把 response body 包成會計數的 body，在 body 結束或被 drop 時印出那一行。一行用一次 `write_all` 寫進鎖住的 stdout。所以所有回應都會記到：429、`no_route` 的 404、面板的 HTML、503。

header 逾時斷掉的連線不會產生請求，所以不會記；Apache 這時記的是 408。這個小差異記進 followups 的差異表。

### 不需要對應的 Apache 和 PHP 設定

- `LimitRequestBody 6291456`：每個 endpoint 自己有大小上限（最大是面板的 6 MB），e2e 的「7 MB 的 body 送到 `/sync` 回 413」照樣成立。
- `ServerTokens Prod`、`ServerSignature Off`：Rust 不送 `Server` header。
- `TraceEnable Off`：TRACE 走一般的路由，回 JSON 錯誤，不會回顯請求內容。
- php.ini：`post_max_size` 和 `max_input_vars` 已經在 `src/http/vars.rs` 寫死；`max_execution_time`、`memory_limit`、`opcache`、`expose_php`、`session.*` 不必對應。

### 測試

- 單元測試：log 行的格式（`%a` 的 IPv4-mapped 還原、`%t`、`%U` 的解碼和跳脫（`%0A` → `\n`、`%22` → `\"`、`%C3%A9` → `\xc3\xa9`、空白原樣）、不出現 query string、`%B` 為 0、`HTTP/1.0`）。
- 整合測試（不需要 DB 的 route，例如 `/health` 和 `no_route`）：注入 1 秒的逾時；只送一半 header 的連線會被關掉；送完一個完整請求後在同一條連線上閒置，連線會被關掉（確認 hyper 的 `header_read_timeout` 真的涵蓋 keep-alive 閒置；不涵蓋的話，要自己在連線外面加閒置逾時）；body 送一半後停住，連線會被關掉；正常請求的 access log 那一行有正確的狀態碼和位元組數。
- parity harness 把 server 的 stdout 和 stderr 都寫進 `target/parity/server.log`（`lib.php:115`），access log 也會在裡面。驗收用的 `grep -E '[0-9a-f]{48}' target/parity/server.log` 還是要沒有輸出，這同時驗證 access log 沒有寫進 token。

## 第 3 節：維運腳本

原則：逐行照抄 PHP 版，只改下面列出的地方，方便和 PHP 版 diff 審查。

### submarine-sync

- 說明文字：`Accounts (the same as php bin/admin.php in the app container)` 改成 `submarine-sync-server admin`；`wait_healthy` 的註解（`it runs migrate.php first`）改成 Rust 的指令。
- `cmd_admin`：`php bin/admin.php` 改成 `submarine-sync-server admin`（`dc run … check` 和 `dc_exec` 兩處）。
- `cmd_admin_password`：
  ```bash
  # The password goes to the program on its standard input, never on a command line.
  hash=$(printf '%s\n%s\n' "$pw" "$pw" | dc run --rm -T --no-deps app submarine-sync-server admin hash-password \
      | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
  ```
  後面的 `[[ $hash =~ ^\$2y\$[0-9]{2}\$[./A-Za-z0-9]{53}$ ]]` 檢查照舊。
- 新增函式 `image_get()`：`dc pull app` 成功就結束；失敗時 `warn` 一行（pull 不到映像，改在本機 build，大概需要 2 GB 記憶體或 swap，以及幾分鐘），再 `dc build app`。
- `cmd_update`：
  - `{ dc build --pull app || dc build app; }` 改成 `image_get`；回滾那段的 `dc build app` 也改成 `image_get`。
  - 沒有 release tag 時退回的 branch：`origin/main` 改成 `origin/master`。
  - `docker image prune` 的 label 改成 `org.opencontainers.image.source=https://github.com/lxtsuddy/submarine-sync-server-rs`。
- 其餘命令（`status`、`start`、`stop`、`restart`、`logs`、`set`、`edit`、`backup`、`backups`、`restore`、`uninstall`）**一字不改**。備份的 tar 結構（`db.sql`、`env`、`info`）、dump 指令和檢查都不變，所以兩個版本的備份可以互相還原。

### install.sh

- 開頭的 `curl` URL 改成 `https://raw.githubusercontent.com/lxtsuddy/submarine-sync-server-rs/master/install.sh`；`REPO_URL` 預設改成 `https://github.com/lxtsuddy/submarine-sync-server-rs.git`。
- 第 6 步：`say "Building the server (a few minutes the first time)"` 和 `docker compose build app` 改成 `say "Getting the server image"`，先 `docker compose pull app`，失敗時警告（同 `image_get` 的文字）再 `docker compose build app`。開頭第 6 點的步驟說明（`builds and starts`）也跟著改。
- 記憶體（900 MB 警告）和磁碟（2.5 GB）的門檻不變，因為正常情況下只需要 pull。記憶體警告的 `Add swap if the build stops.` 保留（退回 build 時仍然適用）。
- install.sh 本身沒有呼叫 php 的地方。
- 版本挑選規則、`--version`、DNS 檢查、防火牆、Docker 安裝都不變。

### setup.sh、.env.example

- `setup.sh` 最後一行：`docker compose exec app submarine-sync-server admin invite you@example.com`。
- `.env.example`：
  - `php bin/admin.php` 改成 `submarine-sync-server admin`（invite、hash-password、check 三處）；
  - hash-password 那行寫成 `docker compose run --rm app submarine-sync-server admin hash-password`；
  - mail 的註解維持 `off or smtp`（PHP 版本來就這樣寫）；其他設定名稱和預設值都不動。

### systemd（deploy/systemd/）

- `submarine-sync-backup.service`、`submarine-sync-backup.timer`：照抄。
- 新增，給「Run without Docker」用：
  - `submarine-sync-server.service`：`ExecStart=/usr/local/bin/submarine-sync-server serve`、`ExecStartPre=/usr/local/bin/submarine-sync-server migrate --wait=90`、`Environment=SUBMARINE_CONFIG_FILE=/etc/submarine-sync-server/config.toml`、`User=submarine-sync`（README 說明怎麼建立這個系統使用者）、`Restart=on-failure`、`TimeoutStopSec=35`，以及收緊設定：`NoNewPrivileges`、`ProtectSystem=strict`、`ProtectHome`、`PrivateTmp`、`PrivateDevices`、`ProtectKernelTunables`、`ProtectKernelModules`、`ProtectControlGroups`、`RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`、`CapabilityBoundingSet=`、`LockPersonality`、`MemoryDenyWriteExecute`、`SystemCallFilter=@system-service`。
  - `submarine-sync-server-cron.service`（`Type=oneshot`，`ExecStart=… cron`，同樣的使用者、設定檔和收緊設定）和 `submarine-sync-server-cron.timer`（`OnCalendar=hourly`、`RandomizedDelaySec=5min`、`Persistent=true`）。

### 從 PHP 版換過來（README 新增一節，不寫新腳本）

用 PHP 版 `install.sh` 裝好的機器：

```sh
sudo git -C /opt/submarine-sync remote set-url origin https://github.com/lxtsuddy/submarine-sync-server-rs.git
sudo submarine-sync update v1.0.0
```

這時執行的是舊的 PHP 版腳本（腳本會先整份讀進來再執行），它會照舊用 `dc build --pull app` 在本機 build Rust 映像：比較慢，但可以完成。換完以後，之後的 update 就改用 pull。compose 的專案名稱、volume、`.env` 都一樣，資料庫直接沿用，`migrate` 是 idempotent 的。README 也寫回到 PHP 版的方法（指令一樣，只把 URL 和 tag 換回去）。

## 第 4 節：Kubernetes（deploy/kubernetes/）

```
deploy/kubernetes/
  base/
    kustomization.yaml      namespace、resources、images（newName/newTag 釘版本）、labels
    namespace.yaml          submarine-sync
    config.yaml             ConfigMap submarine-sync-config：非秘密的 SUBMARINE_*
    deployment.yaml         submarine-sync-server
    service.yaml            ClusterIP，port 8080
    cronjob.yaml            submarine-sync-server-cron
  secret.example.yaml       Secret submarine-sync-secrets 的範本（不在任何 kustomization 裡）
  components/mariadb/
    kustomization.yaml      kind: Component；把 SUBMARINE_DB_HOST patch 成 mariadb
    statefulset.yaml        mariadb:11.4.12，單一副本，PVC 5Gi
    service.yaml            headless Service mariadb
  examples/
    ingress.yaml            ingress-nginx + cert-manager 範例
```

- **ConfigMap**：README 設定表裡每一個非秘密的設定都列出來，值和 compose 的預設相同（空字串表示用程式的預設值）。`SUBMARINE_TRUSTED_PROXIES` 留空，註解說明有 Ingress 時要填 ingress controller 的 pod 網段（CIDR）。秘密的設定（`SUBMARINE_DB_PASSWORD`、`SUBMARINE_TOKEN_PEPPER`、`SUBMARINE_SMTP_PASSWORD`、`SUBMARINE_ADMIN_PASSWORD_HASH`）和 `MARIADB_ROOT_PASSWORD` 放在 Secret 範本裡，註解寫產生方式（`openssl rand -hex 32` 和 `hash-password`）。
- **Deployment**：
  - `replicas: 1`。README 說明可以加副本：限速、session、lock 都在資料庫裡，cron 有 `GET_LOCK`。
  - initContainer `migrate`：`command: ["submarine-sync-server", "migrate", "--wait=90"]`。主容器：`command: ["submarine-sync-server", "serve"]`。用 `command` 繞過 entrypoint，讓 migrate 和 serve 分開，pod 狀態才看得出是哪一步卡住。
  - `envFrom`：ConfigMap 和 Secret。另外加 `SUBMARINE_IN_DOCKER: ""`，讓面板的「Docker gateway 等於本機」規則在 k8s 裡不生效（經過 SNAT 的流量看起來可能是從 gateway 來的）。不設 `SUBMARINE_LISTEN`，用 `0.0.0.0:8080`。
  - readiness 和 liveness：`httpGet` 打 `/health` port 8080。註解說明有 base_path 時要改 path。
  - `securityContext`：`runAsNonRoot: true`、`runAsUser: 33`、`runAsGroup: 33`、`readOnlyRootFilesystem: true`、`allowPrivilegeEscalation: false`、`capabilities.drop: [ALL]`、`seccompProfile: RuntimeDefault`。`/tmp` 用 emptyDir。
  - `terminationGracePeriodSeconds: 35`。resources 給保守的 requests 和 limits（例如 50m/64Mi、記憶體上限 256Mi）。
- **CronJob**：`schedule: "7 * * * *"`、`concurrencyPolicy: Forbid`、`command: ["submarine-sync-server", "cron"]`，env 和 securityContext 都跟 Deployment 一樣。
- **MariaDB component**：`MARIADB_DATABASE=submarine`、`MARIADB_USER=submarine`、`MARIADB_AUTO_UPGRADE=1`，密碼從 Secret 讀。readiness 用 `healthcheck.sh --connect --innodb_initialized`。
- **Ingress 範例**：`nginx.ingress.kubernetes.io/proxy-body-size: 6m`，TLS 用 cert-manager。註解說明 `SUBMARINE_TRUSTED_PROXIES` 和 `SUBMARINE_CLIENT_IP_HEADER`。
- **備份**：k8s 不做 `submarine-sync` 那套。README 寫一段 `kubectl exec statefulset/mariadb -- sh -c 'MYSQL_PWD=… mariadb-dump …'`，dump 參數和 `cmd_backup` 相同，產出的格式一樣。

## 第 5 節：測試

### A. README 和 compose 的對照測試（本 repo `tests/deploy_test.rs`，不需要 DB）

移植 `config-test.php` 上半部（第一期留下的部分），逐條對應：

- 從 `README.md` 解析設定表：以 `` | `SUBMARINE_ `` 開頭的行取第一欄，抓出所有 `` `NAME` ``，`_PORT` 這種縮寫用第一個名稱去掉最後一段再接上。表裡至少要有 20 個名稱。
- 每個名稱都要有一個 case（值、`config::load` 後的欄位、預期值，照 PHP 的 `$cases` 表），而且：用 `SUBMARINE_CONFIG_FILE` 指向一個不存在的檔案、設好那個 env，`config::load` 讀到的值要正確；`docker-compose.yml` 裡要有 `^\s+NAME:`。
- 「share 的配額跟著帳號配額」（`SUBMARINE_QUOTA_MB=3`、`SUBMARINE_QUOTA_RECORDS=111`）、「空值保持預設」（`SUBMARINE_TOKEN_TTL_DAYS=`、`SUBMARINE_SMTP_VERIFY_PEER=`）。
- `.env.example` 要提到 `SUBMARINE_DB_PASSWORD`、`SUBMARINE_TOKEN_PEPPER`、`SUBMARINE_SIGNUP`、`SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL`、`SUBMARINE_KEYS_NEED_PASSWORD` 的 `NAME=`。
- 新增：每個名稱都要以 key 的形式出現在 `deploy/kubernetes/base/config.yaml` 或 `deploy/kubernetes/secret.example.yaml`。
- 新增：版本一致。`Cargo.toml` 的 version、compose app 映像的 tag、`deploy/kubernetes/base/kustomization.yaml` 的 `newTag` 三者相同。
- `config-test.php` 下半部（`problems()` 的檢查）第一期已經移植了。
- env 是整個 process 共用的，所以這些測試要用 `config::load(&Env)` 傳入自己組的 env，不去改 process 的環境變數（跟現有的 config 測試一樣）。

### B. Docker e2e（本 repo `tests/docker/e2e.sh`，從 PHP 版複製後修改）

`Caddyfile.test`、`https-test.yml` 照抄。`e2e.sh` 照 parity README 的分類修改，每一條修改都記錄在新的 `tests/docker/README.md`：

- **PHP 在 runner 容器裡跑**：主機沒有 php。新增 `tests/docker/runner.Dockerfile`：`FROM submarine-parity-runner`（e2e.sh 自己先用 `tests/parity/Dockerfile` build 這個映像，不依賴 `scripts/parity.sh` 跑過），從 `docker:cli` 映像複製 `docker` 和 compose plugin。`smoke-test.php` 用 `docker run --rm --network host -v /var/run/docker.sock:/var/run/docker.sock -v "$PWD:$PWD" -v "$WORK:$WORK" -w "$PWD"` 執行，所以 `$dc` 和 `SUBMARINE_TEST_ADMIN_CMD` 可以照原樣在容器裡使用。`smoke-test.php` 用 `tests/parity/` 那一份。其他步驟仍是主機上的 sh 和 curl。
- 映像：`$dc build -q app`，build 本機的 `submarine-sync-server:e2e`，不 pull。
- 雜湊：`php -r password_hash` 改成 `printf '%s\n%s\n' "$ADMIN_PW" "$ADMIN_PW" | $dc run --rm -T --no-deps app submarine-sync-server admin hash-password`，再用 sed 取出雜湊（第 3 類：PHP 指令換成 Rust 指令）。
- 「每個設定都傳到 app」：原本在 PHP 程式裡呼叫 `Config::load`，屬於第 4 類（in-process 檢查）。改成檢查 `$dc exec -T app env` 裡有 e2e.env 設的值（TTL、配額、mail 上限、verify-peer、面板、keys、proxies、admin hash 不是空的）。env 轉成設定的對應由 A 和 config 單元測試涵蓋。
- `Util::dockerGateway()` 那條：第 4 類，已經在第二期移植成單元測試，刪掉。行為面的兩條（從主機連得到登入頁、其他容器說自己是 `Host: localhost` 會得到 403）保留。
- 「Server header says only Apache」改成「no Server header」。「no X-Powered-By」保留。
- 新增：`TRACE /health` 的回應裡不會出現請求送出的一個標記 header；app log 裡有一行符合 `^[0-9a-f.:]+ \[[^]]+\] "GET /health HTTP/1\.1" 200 [0-9]+ [0-9]+us$`。
- 「what is served」：`/.htaccess`、`/index.php`、`/src/api.php` 等路徑保留（Rust 本來就回 404）。
- 「runs as www-data」保留。「read-only file system」touch 的路徑改成 `/usr/local/bin/x`。
- `php bin/admin.php check` 改成 `submarine-sync-server admin check`；`SUBMARINE_TEST_ADMIN_CMD` 改成 `$dc exec -T app submarine-sync-server admin`。
- 其他檢查（log 輪替、DB 沒有對外 port、app 只綁 127.0.0.1、access log 不記 query string、有 verify 請求、cron 有跑、Caddy、capabilities、rate limit 記的是客戶端位址、面板的 `__Host-` cookie、dashboard）都保留。
- 結尾仍然是 `ALL PASS` 或「N FAILED」，exit code 是失敗數。

### C. 維運腳本測試（本 repo `tests/docker/ops-test.sh`，新增）

PHP 版沒有這部分。但這次 `submarine-sync` 有實質修改，所以補一個。

- 需要 `SUBMARINE_TEST_DISPOSABLE=1`。把 repo 的工作目錄（追蹤中的檔案，含未 commit 的修改）複製到暫存資料夾，在一個 `debian:trixie` 加 docker CLI 的容器裡跑；容器掛 docker socket，暫存資料夾掛在相同路徑。compose 專案名稱用 `submarine-ops`，避免碰到真正的 `submarine-sync`（用 `COMPOSE_PROJECT_NAME`；腳本裡的 `dc` 會讀它）。另外設 `SUBMARINE_IMAGE=submarine-sync-server:e2e`、`SUBMARINE_HTTP_PORT=18081`、`SUBMARINE_BACKUP_DIR=<暫存>/backups`。
- 步驟：
  1. `setup.sh` 產生 `.env`，檢查三個秘密值都有填。
  2. `submarine-sync start` 成功。`status` 印出「answers on 127.0.0.1:18081」。
  3. `submarine-sync invite a@example.test` 印出邀請碼。
  4. `submarine-sync admin-password --generate`：印出密碼和路徑；`.env` 裡的 hash 符合 `$2y$12$`；用那組密碼對面板 POST 登入（設了 `SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1`）會拿到 session cookie。
  5. `submarine-sync backup`、`backups` 列出一個；`restore --yes` 那一個之後，伺服器變回 healthy，而且 restore 之前建的帳號還在。
  6. `submarine-sync set SUBMARINE_QUOTA_MB=7` 加上 `restart`，app 的 env 裡看得到新值。
  7. `update`，包含 pull 失敗退回 build：暫存資料夾是一個 git repo，`origin` 指向另一個本機的 bare repo。初始 commit 打 tag `v0.0.1`，第二個 commit（只改一個註解）打 tag `v0.0.2`，兩者都推到 bare repo。`.env` 的 `SUBMARINE_IMAGE` 設成 `localhost:1/submarine-ops:test`（一個連不到的 registry）；步驟 2 之前先 `docker tag submarine-sync-server:e2e` 成這個名稱，讓 `start` 用本機映像。跑 `update` 前先 `docker rmi` 這個名稱，於是 `submarine-sync update --yes v0.0.2` 會 pull 失敗、印出警告、在本機 build，最後 healthy；`version` 印出 `v0.0.2`；備份資料夾多一個 `before-update` 的備份。
  8. `submarine-sync uninstall --purge --yes --no-backup` 清乾淨，並移除測試用的映像名稱。
- `install.sh` 牽涉 root、套件安裝、防火牆、DNS，不做自動測試。驗收清單裡列一次手動在拋棄式 VM（或 `debian:trixie` 的 systemd 容器）跑 `--no-https`。

### D. Kubernetes e2e（本 repo `tests/kubernetes/e2e.sh`）

- 需要 `SUBMARINE_TEST_DISPOSABLE=1`。主機沒有 kind 和 kubectl：腳本下載指定版本到 `target/k8s-tools/`，核對 sha256（版本和雜湊寫在腳本裡）。
- 用 kind 開叢集 `submarine-k8s-e2e`，`kind load docker-image submarine-sync-server:e2e`。
- 測試用 overlay `tests/kubernetes/overlay/`：base 加 mariadb component，映像換成 `submarine-sync-server:e2e`（`imagePullPolicy: Never`），Secret 用隨機值產生。
- 檢查：
  - migrate initContainer 成功，pod 在 180 秒內 Ready；
  - `kubectl port-forward svc/submarine-sync-server 18082:8080` 之後跑 `smoke-test.php`（在 runner 容器裡，`--network host`，掛 kubeconfig 和 kubectl）。`SUBMARINE_TEST_ADMIN_CMD="kubectl -n submarine-sync exec -i deploy/submarine-sync-server -- submarine-sync-server admin"`；
  - `kubectl create job --from=cronjob/submarine-sync-server-cron` 跑完成功，log 有 `expired sign-ins`；
  - 容器的 uid 是 33，根目錄是唯讀；
  - 面板開著（測試用 Secret 有 hash），測試 overlay 把 `SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL` 設成 `1`：
    - 容器裡 `SUBMARINE_IN_DOCKER` 是空的（`kubectl exec … printenv SUBMARINE_IN_DOCKER` 印出空行），gateway 規則不生效；
    - 另一個 pod 帶 `Host: localhost` 連 Service 的 `/admin`：403（不是本機）；
    - 經 `kubectl port-forward` 用 plain http 打 `http://127.0.0.1:18082/admin`：看到登入頁（port-forward 的連線在 pod 裡來自 127.0.0.1，算本機）。README 的 Kubernetes 一節用這個方式開面板，並提醒：有 service mesh（sidecar 從 127.0.0.1 轉進來）時不要開 `SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL`。
- 結束時刪掉叢集（`SUBMARINE_E2E_KEEP=1` 可以保留）。結尾 `ALL PASS` 或「N FAILED」。

### E. 驗收

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（開 dev DB）全部通過。
- `scripts/parity.sh` 九個 suites 全部 `ALL SUITES PASS`，`grep -E '[0-9a-f]{48}' target/parity/server.log` 沒有輸出。
- A（包含在 `cargo test` 裡）、B、C、D 全部 PASS。
- 手動：`install.sh --no-https` 在拋棄式環境跑一次，`submarine-sync status` 正常。
- 手動：「Moving from the PHP server」跑一次。在拋棄式環境用 PHP 版 `install.sh --no-https` 裝好，建一個帳號，照 README 換成 Rust 版（git 歷史不相關也能 `checkout --detach`；`.env` 保留；舊腳本用新 Dockerfile 在本機 build），確認帳號還在、可以登入。

## 第 6 節：CI/發佈、文件、spec 同步

### GitHub Actions（.github/workflows/）

- `ci.yml`（push、pull_request）：
  - `fmt`、`clippy`；
  - `cargo test`，用 `mariadb:11.4.12` 的 service container，設 `SUBMARINE_TEST_DB_URL`；
  - `scripts/parity.sh`。
- `release.yml`（push tag `v*`，也可以手動觸發）：
  1. 檢查 tag（去掉 `v`）、`Cargo.toml`、compose 和 kustomization 的版本都相同；
  2. `docker build` 本機的 amd64 映像，跑 `tests/docker/e2e.sh`；
  3. 用 `docker/setup-qemu-action`（arm64 執行層的 `apt-get install curl` 要在模擬環境裡跑；Rust 本身是交叉編譯）、`docker/setup-buildx-action`、`docker/login-action`（`GITHUB_TOKEN`，`packages: write`）、`docker/build-push-action`，`platforms: linux/amd64,linux/arm64`，推 `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`；
  4. `gh release create`。
- C、D 比較重，加進 `release.yml` 的 e2e job（`ubuntu-latest` 有 docker，可以跑 kind），也可以手動觸發。
- 本期只寫 workflow 檔。建立 GitHub repo、push、設定 ghcr 套件為公開、推 tag，這些對外的動作由使用者來做。

### docs/RELEASING.md（新增）

發佈步驟：
1. 改 `Cargo.toml` 的 version、compose 的映像 tag、kustomization 的 `newTag`；
2. `cargo test`（包含版本一致檢查）；
3. commit；
4. 打 `vX.Y.Z` tag 並 push；
5. 確認 CI 推好映像、ghcr 套件是公開的。

前提：映像要先推好，使用者才能 `submarine-sync update`。`install.sh` 和 `update` 會挑最新的 tag，而那個 tag 裡的 compose 已經指向對應的映像。

### README.md

以 PHP 的 README 為底，逐節改寫：

- 開頭和「What you need」：說明這是 Rust 版，資料庫和 `.env` 跟 PHP 版通用。
- 安裝、Connect the app、Manage、Install by hand with Docker、HTTPS、帳號、面板、Mail（拿掉 `mail` transport）：`php bin/admin.php` 改成 `submarine-sync-server admin`；「build」改成「pull（或 build）」。
- 設定表：欄名 `In config.php` 改成 `In config.toml`，內容用 TOML 的鍵名；`SUBMARINE_MAIL_TRANSPORT` 那列寫 `off` 或 `smtp`；`SUBMARINE_ADMIN_PASSWORD_HASH` 那列寫 `submarine-sync-server admin hash-password`。設定表格式不變，由 A 檢查。
- 表下面的文字：「rate limits 在 `src/lib/Config.php`」改成本 repo `src/config.rs` 和 `config.toml` 的 `[limits]`；設定錯誤時「Docker 容器起不來」；PHP hosting 的 500 `misconfigured` 那句改成「`serve` 列出每個問題並拒絕啟動」。
- 「Install on PHP hosting without Docker」改成 **Run without Docker**：
  - 取得執行檔：`cargo build --release`，或從映像複製出來（`docker create` 加 `docker cp`）；
  - `config.toml`（複製 `config.example.toml`）；`SUBMARINE_LISTEN`；
  - 建立系統使用者，放好 `deploy/systemd/` 的三個檔，跑 `migrate`；
  - 用自己的反向代理處理 HTTPS（附 Caddy 和 nginx 的範例：`client_max_body_size 6m`、`proxy_pass`、`X-Forwarded-For`，以及 `trusted_proxies` 的設定）；
  - access log 寫在 stdout，會進 journald。
- 新增 **Kubernetes** 一節：manifest 的結構、Secret 怎麼建立、要不要用 mariadb component、Ingress 和 trusted proxies、加副本、備份指令。
- 新增 **Moving from the PHP server** 一節（第 3 節）。
- Backups and upgrades：`update` 改用 pull；備份格式兩邊通用。
- Limits：加上 DB pool（32 條連線、等 5 秒，等不到回 503 `db_unavailable`）和連線逾時（60 秒）。
- Security：access log 不記 query string（Docker 和不用 Docker 都一樣）。
- Tests：`cargo test`、`scripts/parity.sh`、`tests/docker/e2e.sh`、`tests/docker/ops-test.sh`、`tests/kubernetes/e2e.sh`。

### 其他檔案

- `SECURITY.md`：照 PHP 版改寫，回報方式改成 GitHub 私密回報；「保持更新」那段的手動步驟改成 `git pull`、`docker compose pull`、`docker compose up -d`；`config.php` 改成 `config.toml`。
- `LICENSE`：MIT，兩行 Copyright（第 8 項決定）。
- `.gitattributes`：照抄。
- `.gitignore`：在現有內容之外，加上 `/.env`、`/config.toml`、`/.submarine-sync.lock`。

### spec、CLAUDE.md、followups 的同步

- 第一期 spec：「刻意不同之處」第 4 項補一句 entrypoint 設 `[::]:8080` 的說明，加上第 6 項；執行模型那節加上 accept loop、HTTP/1.1、60 秒逾時、access log。
- `CLAUDE.md`：「Decided deviations」補上 `listen` 和 access log，順序和 spec 一致；Commands 加上 e2e、ops-test 和 k8s e2e 的指令；「deployment scripts … would need to call the Rust binaries」那句改成現況。
- `docs/superpowers/phase1-followups.md`：「Before phase 3」的三項處理完就移除（pool：決定不加；README 和 compose 的對照：測試 A；gateway 測試：ENV 只在執行層）。差異表加上「header 逾時的連線：不記 log，Apache 記 408」。

## 開發方式

- branch `phase3-deployment`（從 `master` 的 `9a25647` 開出）。
- 用 `superpowers:writing-plans` 寫實作計畫，用 `superpowers:subagent-driven-development` 執行：每個任務一個子代理，做完審查；最後做整個 branch 的審查。
- 完成後由使用者決定怎麼合併。
