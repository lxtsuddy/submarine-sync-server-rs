# 第一期設計：核心伺服器（Rust 版 submarine-sync-server）

日期：2026-12-02
參考實作：`/home/suddy/submarine-sync-server`，commit `8fcd6f5`（下文的 `src/…`、`bin/…`、`tests/…` 路徑都在 PHP repo 裡）
客戶端：`/home/suddy/Submarine`（`src-tauri/src/cloud.rs`、`cloud_config.rs`、`hlc.rs`）

## 目標與範圍

用 Rust 1:1 複製 PHP 版同步伺服器的 HTTP API 與 CLI。Submarine App 不需修改就能使用，且同一個 MariaDB 資料庫可以在兩個版本之間互換。

整個專案分三期，每期各自走「設計 → 計畫 → 實作」：

| 期 | 內容 |
|---|---|
| **一（本文件）** | 設定、DB 與 migrate、請求處理、auth、sync、sharing、SMTP 寄信、CLI 的 admin/cron/migrate、對照測試工具 |
| 二 | Web 管理面板（`src/admin-panel.php`） |
| 三 | 部署：Dockerfile、docker-compose、`install.sh`、`submarine-sync` 指令改用 Rust 執行檔；README |

除了下列「刻意不同之處」，其餘行為都以 PHP 版為準：路由、JSON、狀態碼、錯誤碼與訊息、header、資料表、設定名稱、CLI 輸出文字和 exit code、信件內容、log 文字。

### 刻意不同之處

1. **設定只在啟動時載入**，執行期間不重新讀取。設定檔改用 **TOML**，鍵的結構與 `Config::defaults()` 相同；路徑由 `SUBMARINE_CONFIG_FILE` 指定，預設是執行檔所在目錄的 `config.toml`。
2. **設定錯誤就拒絕啟動**：每一條問題寫到 stderr，exit code 1。不再回 500 `misconfigured`。`serve` 和所有 CLI 子指令都適用。
3. **不支援 `mail.transport = mail`**（PHP 的 `mail()`）。只接受 `off` 和 `smtp`；設成 `mail` 算設定錯誤，錯誤訊息改為 `SUBMARINE_MAIL_TRANSPORT must be 'off' or 'smtp'.`。
4. **新增 `listen` 設定**（env 名稱 `SUBMARINE_LISTEN`，預設 `0.0.0.0:8080`）。PHP 版由 Apache 負責監聽，所以沒有這個設定。在 Docker 映像裡，如果 `SUBMARINE_LISTEN` 沒設、而且容器有 IPv6（`/proc/net/if_inet6` 存在），entrypoint 會把它設成 `[::]:8080`，對應 Apache `Listen 8080` 的雙棧行為（第三期）。
5. **CLI 和設定錯誤訊息裡提到的 PHP 指令改成 Rust 指令**：`php bin/admin.php` → `submarine-sync-server admin`，`php bin/migrate.php` → `submarine-sync-server migrate`，`config.php` → `config.toml`。其餘文字照舊。
6. **`serve` 自己寫 access log**（第三期）。PHP 版的 access log 由 Apache 寫；Rust 版由 `serve` 照 Apache 的格式 `%a %t "%m %U %H" %>s %B %Dus` 寫到 stdout，只記路徑，不記 query string。細節見 `docs/superpowers/specs/2026-12-03-phase3-deployment-design.md` 第 2 節。

## 第 1 節：整體結構

一個 Cargo package `submarine-sync-server`（lib + bin），edition 2024。

```
src/
  main.rs            clap：serve | migrate [--wait=N] | cron [--loop] | admin <cmd>
  config.rs          Config.php：defaults → TOML → env、normalize、problems()
  db.rs              Bootstrap::connect：pool、found_rows(false)、清掉 ANSI_QUOTES、5 秒逾時
  util.rs            hash_token、random_token、client_ip、rate_key_ip、ip_in_cidr、
                     valid_email、valid_sync_stamp、password_problem、json_shape_ok
  rate_limit.rs  audit.rs  auth.rs  account.rs  sync_delta.rs  mailer.rs
  http/
    response.rs      固定的安全 header、ApiError → {error,message,...}、gzip 回應
    body.rs          read_json：大小上限、Content-Type、gzip 解壓、JSON 形狀檢查
    pipeline.rs      api.php 前段：起始時間、client IP、全域限速、base_path、/api、分派
  routes/
    auth.rs  sync.rs  sharing.rs
  cli/
    admin.rs  cron.rs  migrate.rs
schema.sql           從 PHP repo 原封不動複製，用 include_str! 嵌入
config.example.toml  內容對應 config.example.php
```

主要套件：`axum`、`tokio`、`sqlx`（mysql、runtime-tokio、rustls）、`bcrypt`、`hmac` 加 `sha2`、`flate2`、`serde_json`、`toml`、`clap`、`tokio-rustls` 加 `webpki-roots`（SMTP 用）、`rpassword`、`rand`、`hex`、`base64`。

- **路由不用 axum 的 Router 做比對。** 全部請求進一個 fallback handler，依照 `api.php` 的順序處理：全域限速 → 去掉 base_path → 比對管理面板 → 去掉 `/api` → `match (method, path)` 分派。管理面板的分支先預留給第二期；這一期遇到面板路徑時，照 PHP 在面板關閉時的行為處理（落到一般路由，最後回 404 `no_route`）。
- **錯誤處理**：PHP 的「`sendError` 後直接 `exit`」改寫成 `Result<Response, ApiError>`，用 `?` 往外傳。`ApiError` 包含狀態碼、錯誤碼、訊息、額外欄位，以及額外 header（例如 `Retry-After`）。最外層對應 `api.php` 結尾的 catch：MySQL 錯誤碼 1020、1205、1213 回 503 `busy` 加 `Retry-After: 1`；其他錯誤回 500 `internal`，細節只寫進 log。
- **log** 寫到 stderr，前綴和文字都跟 PHP 的 `error_log` 一樣（`[submarine] …`）。
- **連線**（第三期）：`src/http/conn.rs` 自己的 accept loop，只開 HTTP/1。讀 request head（含 keep-alive 閒置）和每次等 body 資料都是 60 秒逾時，對應 Apache 的 `Timeout 60`。
- **body 上限**：關掉 axum 預設的 2 MB 上限，改由 `body.rs` 照各端點自己的上限檢查。

## 第 2 節：請求處理與執行模型

- **共用狀態**：`AppState { config: Arc<Config>, pool: MySqlPool }`。
- **起始時間**：進入 handler 時記下 `Instant`，對應 `REQUEST_TIME_FLOAT`；`hold_until()` 從這一刻起算。
- **`REMOTE_ADDR`**：取自 `ConnectInfo<SocketAddr>`。IPv4-mapped 位址（`::ffff:a.b.c.d`）要先還原成 IPv4。
- **`client_ip()`**：照 `Util::clientIp` 實作，包括從右往左讀 XFF、去掉 port、主機名只在對方是私有或 loopback 位址時才解析（tokio `lookup_host`，每個請求內快取）。
- **HTTPS 判斷**：只有第二期的管理面板用得到。Rust 伺服器本身只跑 HTTP，因此只能靠信任代理送來的 `X-Forwarded-Proto` 判斷。
- **資料庫**
  - 交易一律用 `sqlx::Transaction`；中途出錯 drop 時會自動 rollback，連線不會帶著交易回到 pool。
  - `RateLimit::hit()` 先 `acquire()` 一條連線，upsert 和 `SELECT LAST_INSERT_ID()` 都在這條連線上跑。
  - SQL 逐字照抄 PHP，唯一的修改是 `SyncDelta` 的動態表名和欄位改用固定字串組成。讀取欄位值一律透過 `db.rs` 的輔助函式（`db::int`、`db::string` 等）：它們依欄位型別解碼 `INT UNSIGNED`、`BIGINT UNSIGNED`、`DECIMAL`（例如 `SUM()` 的結果）等型別，所以不必在 SQL 裡加 CAST。`DATETIME` 透過 sqlx 的 `chrono` 功能解碼。
  - 連線設定要跟 PDO 一致，sqlx 有四個預設值必須改掉：`found_rows(false)`（改到幾列的語意）、`pipes_as_concat(false)` 和 `no_engine_substitution(false)`（不能多加 sql_mode）、`timezone(None)`（session 時區沿用伺服器預設，`NOW()`、`FROM_UNIXTIME()` 才會跟 PHP 一樣）。另外：連線逾時 5 秒；連線後從 session 的 `sql_mode` 拿掉 `ANSI_QUOTES` 和 `ANSI`。
  - CLI 用只有一條連線的 pool（`max_connections(1)`），對應 PHP CLI 的單一連線，`GET_LOCK`/`RELEASE_LOCK` 才會在同一條連線上。
  - 伺服器的 pool（第一期）：上限 32 條連線，借連線最多等 5 秒；等不到（`PoolTimedOut`）視同資料庫連不上，回 503 `db_unavailable`。要不要加一個設定 pool 大小的選項，留到第三期決定。
  - `SyncDelta` 照搬對 42S02（表不存在）的容忍。
- **先回應，再做慢工作**（`sendJsonThenContinue`）：handler 先 `hold_until(account_mail_floor_ms)`，再把寄信工作 `tokio::spawn` 出去，然後回傳 response。spawn 出去的工作自己借 pool 連線，跑限速計數、寄信、audit，不受客戶端斷線影響。
  - 這類回應，以及 `/keys/publish` 的通知回應，都帶 `Connection: close`：PHP 的 `sendJsonThenContinue` 會送這個 header，parity 測試也檢查它。這條取代先前「不要加 `Connection: close`」的說法。
- **計時**：`hold_until` 用 `tokio::time::sleep_until`；`constant_time_jitter` 隨機等 80–220 ms；所有 bcrypt 運算（hash 和 verify）都放進 `spawn_blocking`。
- **優雅關閉**：收到 SIGTERM 時停止接受新連線，等進行中的請求和已 spawn 的寄信工作完成再退出，上限 30 秒。

## 第 3 節：設定與 CLI

### 設定

- 先把 TOML 讀成 `toml::Value`，跟預設值（同樣以 `Value` 表示）照 `Config::merge` 的規則合併：map 逐鍵合併，list 和純量直接取代。接著套用 env；env 的轉換規則照 `Config::fromEnv`，例如整數解析失敗就保留原字串。
- 型別先不強制。`problems()` 逐項檢查型別和範圍，錯誤訊息逐字照抄 PHP；全部通過後才轉成強型別的 `Config` struct。
- 其他照抄的規則：未知的鍵忽略；只設了 `quota.bytes` 或 `quota.records`、沒設分享版時，分享配額沿用同樣的值；正規化包括轉小寫、`from_name` 去掉 CR/LF/NUL、`base_path` 和 `admin.path` 去掉結尾的 `/`；`SUBMARINE_QUOTA_MB` 換算成位元組，`SUBMARINE_TOKEN_TTL_DAYS` 換算成秒。
- 設定檔不存在時跳過；存在但不是合法 TOML 時，視為設定錯誤。

### CLI

參數、輸出文字、exit code 都照 `bin/*.php` 逐字照抄。

- **`migrate [--wait=N]`**：執行嵌入的 `schema.sql`（去掉 `--` 註解，以 `;` 加換行分段），套用 `migrate.php` 裡的升級 ALTER，最後印出 `Database ready: …`。
- **`cron [--loop]`**：搶 `GET_LOCK('submarine_cron', 0)`，照順序執行同一份 SQL 清單（包含分批刪除匿名事件），印出同樣格式的報告；`--loop` 模式每小時跑一次。
- **`admin <cmd> [--yes]`**：支援 invite、reset-code、list、suspend、unsuspend、signout、delete、hash-password、check，邏輯對應 `Admin.php` 與 `bin/admin.php`。
  - 輸出的資料庫文字經過 `clean()`，控制字元換成 `?`。
  - 隱藏輸入密碼：stdin 是終端機時用 `rpassword::read_password`；不是終端機時（例如測試用 pipe 餵入）直接讀一行，對應 PHP 的 `ask()`。
  - `hash-password` 輸出 `SUBMARINE_ADMIN_PASSWORD_HASH='$2y$12$…'`。
- **`serve`**：只啟動 HTTP 伺服器，不自動跑 migrate。

### 密碼雜湊相容性

- 新產生的雜湊一律是 `$2y$12$`（bcrypt crate 要明確指定 `Version::TwoY`）。
- PHP 留下的 `$2y$10$`、`$2y$12$` 都能驗證。
- 登入成功時，若雜湊的 cost 不是 12，就重新產生並寫回（對應 `api.php:500` 的 `password_needs_rehash`）。
- 用來讓「查無帳號」也花一樣時間的 dummy hash，照抄 `Auth::DUMMY_HASHES` 裡 cost 12 的那個。

### SMTP（`mailer.rs`）

手寫，照 `Mailer.php` 實作，不用 lettre，這樣錯誤訊息、AUTH 方式和 header 才能逐字一致：

- 連線流程：EHLO；需要時 STARTTLS（伺服器沒提供 STARTTLS 就不寄）；EHLO 有列 PLAIN 時用 AUTH PLAIN，否則用 AUTH LOGIN；接著 MAIL FROM、RCPT TO、DATA，對以 `.` 開頭的行做 dot-stuffing，最後 QUIT。
- TLS 用 `tokio-rustls` 加 `webpki-roots`。`smtp_verify_peer = false` 時改用不驗證憑證的 verifier。
- 連線和每次讀寫的逾時都是 10 秒。
- header 的順序、`From` 的編碼、`Date`（RFC 2822）、`Message-ID` 的網域，以及信件正文和結尾的 `— from_name` 簽名，都照 PHP 產生。
- 寄信失敗時，log 寫 `[submarine] mail not sent: …`，audit 記 `mail_failed`，detail 是錯誤訊息。log 裡不出現收件位址和驗證碼。

## 第 4 節：測試策略

### 第一層：Rust 單元測試與資料庫整合測試（`cargo test`）

- 需要資料庫的 Rust 整合測試（`tests/*.rs`）只在設了 `SUBMARINE_TEST_DB_URL` 時執行，沒設時直接略過。`scripts/dev-db.sh` 用 Docker 在 `127.0.0.1:13306` 開一個 `mariadb:11.4.12` 給這些測試用。

- `json-shape-test.php` 和 `config-test.php` 整份改寫成 Rust 測試，案例逐條照搬。`config-test.php` 涵蓋 env 表、正規化和每一條 problems 訊息；其中比對 README 和 docker-compose 的部分屬於第三期。
- `util` 的純函式各寫單元測試，案例取自 PHP 測試裡用到的輸入。
- 單元測試不需要資料庫。

### 第二層：對照測試

- 從 `8fcd6f5` 複製 `tests/*.php` 到 `tests/parity/`，並在 `tests/parity/README.md` 記下來源 commit 和每一處修改。
- `lib.php` 的修改：
  - 測試程式照舊從 PHP 陣列設定檔取得資料庫連線和 pepper（見下一點）。
  - 用 `proc_open` 啟動 Rust 伺服器（`$SUBMARINE_TEST_BIN serve`），stderr 導到 `SUBMARINE_TEST_SERVER_LOG`，並等 `/health` 回應。
  - `setConfig()` / `restoreConfig()`：把 PHP 陣列轉成 TOML 寫檔，然後重啟伺服器並等 `/health`。
  - 新增 `cli([...])`，取代測試裡直接呼叫 `php bin/*.php` 的地方。
- 測試程式本身需要合併過預設值的設定（例如 `auth-test.php` 會讀 `$cfg['limits']['login_fail_floor_ms']`），所以 `tests/parity/php-lib/` 放一份 PHP 的 `src/lib/*.php`，**只給測試程式**計算設定和連資料庫用。設定檔有兩份：測試讀寫的 PHP 陣列檔，以及 `lib.php` 每次由它產生、給 Rust 伺服器的 TOML。
- 斷言的修改只有四種：
  1. 原本期待 500 `misconfigured` 的檢查，改成驗證伺服器啟動失敗、exit code 非零，而且 stderr 包含對應的問題訊息；
  2. 刪掉用到 `mail` 傳輸的情境；
  3. `admin-test.php` 拆成兩份：CLI 部分改名為 `admin-cli-test.php`，這一期就要通過（它要自己先建立原本由面板段落建立的 `bob@stage.test`）；面板部分留在 `admin-test.php`，第二期再啟用；
  4. 在測試行程裡直接呼叫 PHP 內部函式的檢查（`Util::validEmail`、`clientIp`、`isHttps`、`validSyncStamp`、`rateKeyIp`、`Auth::dummyHash`、`dockerGateway`），在對照環境裡測到的是 PHP 而不是 Rust。這些案例逐條移到 Rust 單元測試，再從對照測試刪掉。

  其他斷言一律不改。CLI 輸出文字的比對（例如 `Give the email`、`Database ready`）照舊，因為只有指令名稱改了。
- 執行方式：`scripts/parity.sh [suite…]`
  1. 在主機上 `cargo build --release`。主機是 Debian 13 trixie，跟測試映像相同，執行檔可以直接放進容器跑。
  2. 用 `tests/parity/compose.yml` 啟動 `mariadb:11.4.12` 和測試容器（`php:8.4-cli-trixie` 加 `pdo_mysql`），執行檔掛進測試容器。
  3. 執行 `migrate`，再逐一跑測試套件。
  4. 使用獨立的 compose 專案名稱與 port，結束後移除；腳本自動帶上 `SUBMARINE_TEST_DISPOSABLE=1`。

### 開發流程與驗收

- 採 TDD：先寫單元測試或找到對應的對照斷言，看它失敗，再實作。
- 第一期驗收標準：
  - `cargo test` 全部通過；
  - `cargo clippy --all-targets -- -D warnings` 沒有警告；
  - 對照測試的 `api-test`、`auth-test`、`delta-test`、`gzip-test`、`mail-test`、`smoke-test`，以及 `admin-test` 的 CLI 部分，全部 `ALL PASS`；
  - 會量回應時間的檢查，在負載低的機器上能穩定通過。
