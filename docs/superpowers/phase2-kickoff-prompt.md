我們要推進 submarine-sync-server-rs 的第二期：Web 管理面板。

## 背景

- 這個 repo（/home/suddy/submarine-sync-server-rs）是 PHP 版同步伺服器（/home/suddy/submarine-sync-server，commit 8fcd6f5）的 Rust 1:1 複製版。
- 第一期（核心伺服器、CLI、對照測試工具）已在 2026-12-03 合併進 master（846e816）。PHP 的 8 個測試套件打 Rust 伺服器，443 個檢查全部通過。
- 開工前先讀：
  - `CLAUDE.md`
  - `docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`：第一期設計，裡面有五項刻意不同之處和各項決定
  - `docs/superpowers/phase1-followups.md`：第一期遺留事項，有「第二期開工前」的清單
  - `tests/parity/README.md`：對照測試怎麼改、怎麼跑

## 第二期範圍

照 PHP 的 `src/admin-panel.php`（379 行）1:1 移植 Web 管理面板。規則見 CLAUDE.md 的 Port rule：PHP 程式碼就是規格，HTML 文字、cookie、CSP、錯誤訊息、audit 事件都要一致。

面板要做的事：
- 只在設了 `admin.password_hash` 時開啟，位置在 `admin.path`。
- 預設只接受 HTTPS（直接或經信任的代理）。`allow_http_local` 打開時，才允許本機瀏覽器用 http 連線。
- 登入防暴力破解：每個 IP 15 分鐘內 5 次、全站一小時內 50 次。
- session cookie 依情況用 `__Host-` 或 `__Secure-` 前綴，資料庫只存它的 HMAC，`admin_sessions` 表已經在 schema 裡。
- session 有三種結束方式：閒置 30 分鐘、滿 12 小時、或密碼雜湊改變。
- 每個操作都要帶 CSRF token。
- CSP 不允許任何 script，只允許帶 nonce 的 style。
- 帳號列表要分頁、要做跳脫；另有統計數字。
- 操作有 invite、reset code、suspend、unsuspend、signout、delete。

## 已知要處理的點

1. **路由**：`src/http/pipeline.rs` 在「去掉 base_path 之後、去掉 `/api` 之前」留了管理面板的位置，對應 PHP 的 `api.php:197-202`，現在是直接放行。要改成真的接到面板。
2. **共用 Admin 邏輯**：PHP 的 `Admin.php` 邏輯在第一期寫進了 `src/cli/admin.rs`。面板要共用同一套，應該先抽成獨立模組（例如 `src/admin.rs`），CLI 和面板都呼叫它。
3. **HTTPS 判斷**：`util::is_https` 已經做好。`Util::dockerGateway()`（容器的預設閘道，判斷「本機」時用）還沒做，要移植成 Rust，並補上單元測試。
4. **對照測試**：
   - `tests/parity/admin-test.php` 是面板的測試，第一期沒跑。第 56 行在測試行程裡直接呼叫 PHP 的 `dockerGateway()`，要照第四種斷言修改處理：刪掉，改寫成 Rust 單元測試。
   - 然後把 `admin-test` 加進 `tests/parity/run.sh` 的預設清單。
   - 驗收標準：`scripts/parity.sh` 全部套件 `ALL SUITES PASS`，包含 `admin-test`。
5. **密碼雜湊格式**：設定檢查目前也接受 argon2（`$argon2i$`、`$argon2id$`）。PHP 的 `password_verify` 能驗 argon2，Rust 端要決定加上 argon2 驗證，還是在設定檢查只接受 bcrypt。這是規格決定，要問我。
6. **CSP nonce 與 HTML 輸出**：PHP 用字串拼 HTML，Rust 也直接拼字串，不引入模板引擎，以免輸出和 PHP 不同。這點在設計階段確認。

## 開發環境

- 開發用資料庫：`eval "$(scripts/dev-db.sh)"`，Docker 容器 `submarine-dev-db`，port 13306。
- 對照測試：`scripts/parity.sh [suite ...]`，server log 在 `target/parity/server.log`。
- 主機沒有 php，PHP 只在測試容器裡跑。

## 流程（跟第一期一樣）

1. 先用 `superpowers:brainstorming`，這是架構級任務。逐一問我問題、提方案、分節確認設計。
2. 設計存到 `docs/superpowers/specs/<日期>-phase2-admin-panel-design.md` 並 commit。
3. 用 `superpowers:writing-plans` 寫實作計畫。
4. 用 `superpowers:subagent-driven-development` 執行：每個任務一個子代理，做完審查；最後做整個 branch 的審查。
5. 在新 branch `phase2-admin-panel` 上開發，完成後由我決定怎麼合併。

用繁體中文跟我溝通。
