我們要推進 submarine-sync-server-rs 的第三期：部署。

## 背景

- 這個 repo（`/home/suddy/submarine-sync-server-rs`）是 PHP 版同步伺服器的 Rust 1:1 複製版。PHP 版在 `/home/suddy/submarine-sync-server`，對照的是 commit `8fcd6f5`。
- 前兩期都在 2026-12-03 合併進 `master` 了：
  - 第一期是核心伺服器、CLI 和對照測試工具，合併點 `846e816`；
  - 第二期是 Web 管理面板，合併點 `9a25647`。
- 目前 `scripts/parity.sh` 的 9 個 PHP 套件全部通過，包括 `admin-test`。
- 開工前先讀：
  - `CLAUDE.md`，特別是「Decided deviations」。
  - `docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`：第一期設計，有刻意不同之處、執行模型和 DB pool 的決定。
  - `docs/superpowers/specs/2026-12-03-phase2-admin-panel-design.md`：第二期設計。
  - `docs/superpowers/phase1-followups.md`：裡面的「Before phase 3 (deployment)」是這期開工前要處理的清單。
  - `tests/parity/README.md`：對照測試怎麼改、怎麼跑。

## 第三期範圍

把 PHP repo 的部署部分換成用 Rust 執行檔，使用方式和行為維持 1:1。目標是：照 PHP 版 README 部署過的人，換成 Rust 版時不用學新流程；同一個資料庫和 `.env` 兩邊都能用。

PHP repo 裡要對應的檔案：

| 檔案 | 內容 |
|---|---|
| `Dockerfile` | `php:8.4.26-apache-trixie`，Apache 監聽 8080，以 www-data 執行，`SUBMARINE_IN_DOCKER=1`，`HEALTHCHECK` 用 curl 打 `/health`（會加上 base_path） |
| `docker/entrypoint.sh` | 啟動 web 時先跑 `migrate.php --wait=90`，其他指令照原樣執行 |
| `docker/apache.conf`、`docker/security.conf`、`docker/php.ini` | Apache 和 PHP 的設定（見下方「已知要處理的點」第 3 點） |
| `docker-compose.yml`（158 行） | `db`（mariadb:11.4.12）、`app`、`cron`（`php bin/cron.php --loop`）、`caddy`（https profile） |
| `Caddyfile` | 反向代理到 `app:8080`，body 上限 6MB，拿掉 Server header |
| `.env.example`、`setup.sh` | 設定範本，產生帶隨機密碼的 `.env` |
| `install.sh`（440 行） | 一鍵安裝：檢查機器、裝 Docker、放到 `/opt/submarine-sync`、產生 `.env`、開防火牆、啟動、安裝 `submarine-sync` 指令和每日備份、印出邀請碼 |
| `submarine-sync`（657 行） | 維運指令：status / start / stop / restart / logs / update / set / edit / admin / admin-password / backup / backups / restore / uninstall |
| `deploy/systemd/submarine-sync-backup.{service,timer}` | 每日備份 |
| `tests/docker/e2e.sh`（142 行），加上 `Caddyfile.test`、`https-test.yml` | 整個 Docker 堆疊的端對端測試 |
| `README.md`（368 行）、`SECURITY.md`、`LICENSE`、`.dockerignore`、`.gitattributes`、`.gitignore` | 文件和雜項 |

不在範圍內：`public/`、`.htaccess`、`config.example.php`。它們是 PHP 和 Apache 專用的，Rust 版已經有 `config.example.toml`。

## 已知要處理的點

1. **呼叫 PHP 的地方**。這些在 Rust 映像裡沒有 php 可用，都要換掉：
   - `docker/entrypoint.sh` 的 `migrate.php` 改成 `submarine-sync-server migrate --wait=90`；
   - compose 裡 cron 的 `php bin/cron.php --loop` 改成 `submarine-sync-server cron --loop`；
   - `submarine-sync` 的 `cmd_admin`：`php bin/admin.php ...` 改成 `submarine-sync-server admin ...`；
   - `submarine-sync admin-password` 用 `php -r 'password_hash(...)'` 產生雜湊。`submarine-sync-server admin hash-password` 會問兩次密碼，stdin 不是終端機時各讀一行；輸出的是說明文字加上 `SUBMARINE_ADMIN_PASSWORD_HASH='$2y$12$…'`。要決定怎麼從輸出取出雜湊，或者加一個只印雜湊的方式。加的話就是新的刻意不同之處，要問我。
   - `setup.sh`、`.env.example`、README 和 `install.sh` 結尾印出的 `php bin/admin.php` 提示，照刻意不同之處第 5 項改成 `submarine-sync-server admin`。
   - `.env.example` 和 README 裡提到 `mail` transport 的文字要拿掉（刻意不同之處第 3 項）。
2. **映像**：
   - 用 multi-stage build：`rust:*-trixie` 編譯，執行層用 `debian:trixie-slim` 或更小的映像。
   - 不能用 root 執行，`EXPOSE 8080`，保留 `ENV SUBMARINE_IN_DOCKER=1`（面板的本機規則要用）。
   - `HEALTHCHECK` 的 base_path 處理要跟 PHP 一樣。執行層要不要裝 curl 或 wget，由設計決定。
   - 設定檔：容器裡的設定主要靠環境變數。`SUBMARINE_CONFIG_FILE` 預設是執行檔旁邊的 `config.toml`，不存在時會跳過；要確認容器裡的路徑和權限。
3. **Apache 和 PHP 設定裡的行為**。Rust 自己監聽，沒有 Apache，所以要逐項決定要補上、忽略，還是記成差異：
   - **access log**：Apache 把 `%a %t "%m %U %H" %>s %B %Dus` 寫到 stdout，**只記路徑，不記 query string**，因為 verify code 放在 `GET /auth/verify?token=...` 裡。`submarine-sync logs` 會顯示這份 log。Rust 版目前沒有 access log，要不要做、格式怎麼定，要問我。
   - `LimitRequestBody 6291456`、`Timeout 60`、`ServerTokens Prod`、`ServerSignature Off`、`TraceEnable Off`。
   - php.ini 的 `post_max_size = 6M` 和 `max_input_vars` 已經在第二期寫死在 `src/http/vars.rs`。`max_execution_time = 30`、`memory_limit` 不必對應。
4. **對照測試和 e2e**：
   - 把 `tests/docker/e2e.sh` 複製到這個 repo，照第一期的四種斷言修改改寫，修改要記錄在 `tests/parity/README.md` 或另一份 README。它在 app 容器裡跑 `php -r` 好幾次：產生雜湊、讀設定、呼叫 `Util::dockerGateway()`；也在主機上跑 `php tests/smoke-test.php`。主機沒有 php，要放進測試容器裡跑。
   - e2e 會檢查 `/.htaccess`、`/index.php`、`/src/api.php` 這些路徑都抓不到。Rust 版這些本來就是 404，檢查可以保留。
   - 第一期留下的 `config-test.php` README 和 `docker-compose.yml` 對照檢查要補回來：README 設定表列出的每個設定都要能讀到，而且 compose 要把它們全部傳給 app。照第一期的做法改寫成 Rust 測試。
   - `util::tests::the_gateway_rule_is_only_for_the_docker_image` 在 `SUBMARINE_IN_DOCKER=1` 時會失敗。如果測試會在映像裡跑，要處理。
5. **DB pool 大小**（followups 有記）：目前是 32 條連線、等 5 秒，等不到就回 503 `db_unavailable`。要不要加一個設定 pool 大小的選項？加的話是第六項刻意不同之處，要改 spec。這是規格決定，要問我。
6. **發佈來源**：`install.sh` 的 `REPO_URL` 是 PHP 版的 GitHub repo，`submarine-sync update` 依 tag 更新。Rust repo 目前沒有 remote。要問我：
   - 程式碼從哪個 repo 取得；
   - 映像在安裝的機器上 build，還是發佈預先 build 好的映像（例如 ghcr）；
   - 版本 tag 怎麼訂。
   在 build 的機器上 build 的話，`install.sh` 的記憶體和磁碟檢查可能要調整，因為 Rust 編譯比較吃資源。
7. **README**：要寫一份 Rust 版的 README。設定表要跟 `Config::problems` 和 `docker-compose.yml` 一致，第 4 點的測試會檢查。其中「Install on PHP hosting without Docker」這一節，Rust 版要改成什麼內容（例如直接執行執行檔加 systemd，或者整節拿掉），要問我。
8. **備份和還原**：照 PHP 的 `submarine-sync` 逐字對應，資料庫的 dump 格式不變。這樣同一份備份在兩個版本之間都能還原。

## 開發環境

- 開發用資料庫：`eval "$(scripts/dev-db.sh)"`，Docker 容器名 `submarine-dev-db`，port 13306。
- 對照測試：`scripts/parity.sh [suite ...]`，server log 在 `target/parity/server.log`。
- 主機沒有 php 和 mariadb，只有 docker。PHP 只在測試容器裡跑，映像是 `submarine-parity-runner`，由 `scripts/parity.sh` build。
- 面板的 golden 頁面由 `src/panel/testdata/make.sh` 產生，它只在 PHP repo 停在 `8fcd6f5` 時才會執行。不可以手動修改這些檔案。

## 流程（跟前兩期一樣）

1. 先用 `superpowers:brainstorming`，這是架構級任務。第 1、3、5、6、7 點有規格決定，要逐一問我；然後提方案，分節確認設計。
2. 設計存到 `docs/superpowers/specs/<日期>-phase3-deployment-design.md` 並 commit。
3. 用 `superpowers:writing-plans` 寫實作計畫。
4. 用 `superpowers:subagent-driven-development` 執行：每個任務一個子代理，做完審查；最後做整個 branch 的審查。
5. 在新 branch `phase3-deployment` 上開發，完成後由我決定怎麼合併。
6. 驗收至少包括：
   - `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（有開 dev DB）全部通過；
   - `scripts/parity.sh` 全部套件 `ALL SUITES PASS`；
   - 改寫後的 Docker e2e 全部 PASS；
   - README 和 compose 的對照測試通過。

用繁體中文跟我溝通。
