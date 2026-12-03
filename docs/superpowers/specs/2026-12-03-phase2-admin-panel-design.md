# 第二期設計：Web 管理面板

日期：2026-12-03
參考實作：`/home/suddy/submarine-sync-server`，commit `8fcd6f5`（下文的 `src/…`、`bin/…`、`tests/…` 路徑在 PHP repo 裡；`src/…` 之外標了 Rust 的路徑在本 repo）
前一期：`docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`、`docs/superpowers/phase1-followups.md`

## 目標與範圍

照 `src/admin-panel.php`（379 行）1:1 移植 Web 管理面板：HTML 文字、cookie、header、CSP、狀態碼、錯誤訊息、audit 事件都跟 PHP 一致。面板只在設了 `admin.password_hash` 時開啟，位置是 `base_path + admin.path`。

順帶完成：
- 把 `Admin.php` 的邏輯從 `src/cli/admin.rs` 抽成共用模組，CLI 和面板都用它；
- 移植 `Util::dockerGateway()`；
- `auth::password_verify` 支援 argon2；
- `admin-test` 加進對照測試的預設清單。

### 本期的規格決定

1. **argon2 雜湊照 PHP 支援。** 設定檢查本來就接受 `$2y$`（長度 60）、`$argon2i$`、`$argon2id$`。PHP 的 `password_verify` 三種都能驗，Rust 加 `argon2` crate 補上後兩種。這是 1:1，不算刻意不同之處。
2. **刻意不同之處第 5 項擴大到面板的 HTML 文字。** 第 5 項原本只涵蓋 CLI 和設定錯誤訊息，這期把面板文字也納入：PHP 寫 `php bin/admin.php` 的兩處都改成 `submarine-sync-server admin`。改後的文字（其餘逐字照抄）：
   - 「HTTPS needed」頁：
     `The admin panel only opens over HTTPS, so the password and the session can't be read on the way. Open it at its https:// address, or use the command line: <code>submarine-sync-server admin</code>. (For a browser on the server itself, plain http can be switched on with SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL.)`
   - 登入限速訊息：
     `Too many failed tries. Wait a while, or use submarine-sync-server admin on the server.`
3. **POST 表單照 PHP 解析兩種格式**：`application/x-www-form-urlencoded` 和 `multipart/form-data`（multer）。限制照 PHP 的部署設定（`docker/php.ini`）：
   - `post_max_size = 6M`：body 超過時當作沒有欄位；
   - `max_input_vars = 1000`：只保留前 1000 個變數。
   multipart 的邊界情況（缺少 `name` 的部分、怪異的 boundary、非 UTF-8 的名稱）依 multer 的行為，不追 PHP 的 rfc1867 解析器，記進 followups 的小差異表。
4. **HTML 直接拼字串**，逐字照抄 PHP 的字串，不用模板引擎。

## 第 1 節：模組結構

採「面板是 pipeline 的一個分支，回傳擴充過的 `Reply`」。另外考慮過兩個做法，都沒有採用：
- 面板用獨立的 axum Router：面板的順序會跑到全域限速和 base_path 之前，或要重寫那兩段；
- 面板 handler 直接回 `axum::Response`：DB 錯誤得自己轉成 JSON，等於把錯誤路徑再接一次。

```
src/admin.rs            Admin.php：從 cli/admin.rs 抽出 Admin、Found、Code、Listed、filter()，新增 totals()
src/cli/admin.rs        只留 bin/admin.php 的部分：參數、輸出、ask、check、list 的排版
src/panel/
  mod.rs                admin-panel.php 的流程：門檻 → method → session → 登入 → 動作 → 頁面
  html.rs               h()、admin_page()（CSS 原封照抄）、bytes_text、when_text、有效期限文字、表單片段、self 網址
  session.rs            cookie 名稱與路徑、pw_tag、讀取／續期／刪除 session、Set-Cookie 字串
src/http/vars.rs        PHP 的 $_GET / $_POST / $_COOKIE
src/http/response.rs    Reply 的 body 改成 enum；HTML 的 header 組；Set-Cookie 可以有多行
src/http/pipeline.rs    面板分支；Ctx::read_post()
src/util.rs             docker_gateway()、gateway_from_route()
src/auth.rs             password_verify 依前綴分流到 bcrypt 或 argon2
src/php.rs              urlencode()、http_build_query()、number_format()（整數）、ctype_digit()
```

依賴方向：`panel` 用 `admin`、`http::vars`、`util`、`auth`、`rate_limit`、`audit`；`cli::admin` 用 `admin`；`admin` 不依賴 HTTP，也不依賴 CLI。

### `src/admin.rs`

- `pub struct Admin<'a> { pool, config, mode: audit::Mode, actor_ip }`。CLI 傳 `(Mode::Cli, "cli")`，對應 `new Admin($db, $config, new Audit($db), 'cli')`；面板傳 `(Mode::Web, ctx.ip)`。
- `pub enum AdminError { Invalid(String), Db(sqlx::Error), Internal(&'static str) }`：
  - `Invalid` 對應 PHP 的 `InvalidArgumentException`；
  - `Db` 是 PDOException；
  - `Internal` 是 PHP 版不會發生、Rust 自己加的不變量檢查。
- 方法和 SQL 逐字照抄現有的 Rust 版（也就是 `Admin.php`）：`find`、`by_id`、`invite`、`reset_code`、`suspend`、`unsuspend`、`sign_out`、`delete`、`list`、`count`。新增：
  - `totals()`：三段 SQL 逐字照抄 `Admin.php:265-287`。`accounts` 先放 `{active: 0, pending: 0, banned: 0}`，再填入分組結果；`bytes = (personal_hex + shared_hex) / 2`（intdiv）；`records` 是個人和分享兩邊相加。
- CLI 的對應：
  - `Invalid` → 訊息印到 stderr，exit 1；
  - `Internal`、`Db` → exit 255。
  CLI 的輸出和 exit code 都跟第一期相同。

## 第 2 節：請求流程

### 進入面板

`pipeline::run` 在得出 `route`（去掉 base_path 之後、去掉 `/api` 之前）之後、`routes::dispatch` 之前比對，兩個條件都成立才進入 `panel::handle(ctx)`：
- `admin.password_hash` 不是空的；
- `rtrim(route, '/') == admin.path`。

這對應 `api.php:197-202`。全域限速已經在前面算過，順序跟 PHP 一樣。

### 讀取請求變數

**`Ctx::read_post()`**：取出原始 body，**不套用** `read_json` 的規則（Content-Type 415、Content-Encoding、JSON 形狀檢查都不適用）。只做這幾件事：
- method 不是 POST：沒有欄位；
- body 超過 6 MB（6 × 1024 × 1024）：沒有欄位；
- 依 Content-Type 的 media type（不分大小寫，去掉參數）分流：
  - `application/x-www-form-urlencoded` 用 urlencoded 解析；
  - `multipart/form-data` 用 multer 解析（boundary 取自 Content-Type）；
  - 其他類型：沒有欄位。

**`http::vars`**：PHP 的 `php_register_variable` 規則，GET、POST、COOKIE 三者共用。
- 值可以是字串，也可以是陣列（`enum Var { Str(String), Arr }`）。面板只用 `is_string`，所以陣列的內容不必保留。
- 名稱轉換：
  - 去掉開頭的空白；
  - 第一個 `[` 之前的 `.` 和空白換成 `_`；
  - 有 `[` 時，`[` 之前的部分是鍵，值變成陣列；
  - 名稱轉換後是空的，整個變數略過。
- 同名時：GET 和 POST 後面的覆蓋前面的，COOKIE 保留第一個。
- 編碼：
  - urlencoded 的名稱和值都用 `+` 加百分比編碼解碼；
  - COOKIE 以 `;` 分隔，去掉名稱前面的空白，以第一個 `=` 分開名稱和值；名稱不解碼，值做 rawurldecode（`+` 不轉成空白）；
  - multipart 的欄位值保持原樣，有 `filename` 的部分略過（那會進 `$_FILES`）。
- 每個來源只保留前 1000 個變數（`max_input_vars`）。
- 非 UTF-8 的位元組用 lossy 轉換。

### `panel::handle`（`admin-panel.php` 由上而下）

1. **準備**
   - `panel = base_path + admin.path`、`pw_hash`、`pepper`、`now`。
   - `https = util::is_https(...)`。
   - `remote = ctx.remote`。
   - `proxied`：請求帶了下列任何一個 header 就算，空值也算：`X-Forwarded-For`、`X-Forwarded-Proto`、`X-Forwarded-Host`、`Forwarded`、`X-Real-IP`、`CF-Connecting-IP`、`X-Forwarded-Server`、`Via`。
   - `host`：Host header 轉小寫，去掉結尾的 `:\d+`。
   - `from_here`：remote 是 `127.0.0.1` 或 `::1`，或者 remote 不是空的、而且等於 `util::docker_gateway()`。
   - `local = allow_http_local && !proxied && from_here && host ∈ {"localhost", "127.0.0.1", "[::1]"}`。這一段寫成純函式，方便單元測試。
   - `nonce`：16 個隨機位元組做 base64（標準字母表，有 padding）。

2. **門檻**
   - 不是 https 也不是 local：回 403，標題 `Admin panel`，內容是「HTTPS needed」卡片（文字見規格決定 2）。
   - method 不是 GET、HEAD、POST：回 405，加 `Allow: GET, POST`，內容是 `<p>Method not allowed.</p>`。
   - HEAD 的回應 body 由 hyper 自動拿掉。

3. **Session**
   - `at_root = base_path == ""`。
   - cookie 名稱：
     - 不是 https：`submarine_admin`；
     - https 且 `at_root`：`__Host-submarine_admin`；
     - https 但不在根目錄：`__Secure-submarine_admin`。
   - cookie 路徑：https 且 `at_root` 時是 `/`，其他情況是 `panel`。
   - `pw_tag = hex(sha256(pw_hash))` 取前 16 個字元。
   - 讀 `$_COOKIE[name]`，值必須符合 `^[0-9a-f]{64}$`。符合時用 `SELECT token_hash, csrf, pw_tag, created_at, seen_at, flash FROM admin_sessions WHERE token_hash = ?` 查，參數是 `hash_token(raw, pepper)`。
     - 有這一列，`hash_equals(pw_tag)` 成立，`now - seen_at <= 1800`，`now - created_at <= 43200`：這就是 session，執行 `UPDATE admin_sessions SET seen_at = ? WHERE token_hash = ?`。
     - 有這一列但條件不合：執行 `DELETE FROM admin_sessions WHERE token_hash = ?`。

4. **沒有 session：登入**
   - 只有 `POST` 而且 `do`（照 `$_POST['do'] ?? ''`）是 `login` 才處理。
   - 先計數：`ip_tries = rate_limit::hit("admin:login:ip:{rl_ip}", 900)`，`all_tries = hit("admin:login:all", 3600)`。
   - `ip_tries > 5 || all_tries > 50`：
     - 只有 `ip_tries == 6 || all_tries == 51` 時才寫 audit `(None, None, ip, "admin_login", false, "rate_limited")`（Web 模式）；
     - 錯誤訊息是登入限速訊息；
     - 不暫停。
   - 否則驗密碼：`given` 是字串才取，否則是 `''`。三個條件都成立才算通過：`len <= 1024`、不含 NUL、`auth::password_verify(given, pw_hash)`。
     - **成功**：
       1. `rate_limit::reset(ip 桶)`；
       2. `token = random_token(32)`；
       3. `INSERT INTO admin_sessions (token_hash, csrf, pw_tag, ip_address, created_at, seen_at) VALUES (?, ?, ?, ?, ?, ?)`，值是 `hash_token(token)`、`random_token(32)`、`pw_tag`、`mb_substr(ip, 45)`、`now`、`now`；
       4. Set-Cookie，值是 token，expires 0；
       5. audit `admin_login` 成功；
       6. 303 到 `panel`。
     - **失敗**：audit `(…, "admin_login", false, "bad_password")`，`tokio::time::sleep(500 ms)`，錯誤訊息 `Wrong password.`。
   - 有錯誤訊息時回 401，否則回 200。內容都是登入頁，標題 `Submarine sync: admin`，HTML 逐字照抄 `admin-panel.php:225-229`，表單的 `action` 是 `h(panel)`。

5. **登入後：共同準備**
   - `csrf = session.csrf`，`admin = Admin { mode: Web, actor_ip: ctx.ip, … }`。
   - `q`：`$_GET['q']` 是字串才取，否則 `''`；trim 後 `mb_substr(…, 100)`。
   - `page = max(1, min(100000, int))`：
     - 字串用 `php::int_from_str` 轉整數；
     - 陣列算 1；
     - 沒有這個參數算 1。
   - `self = panel`；`q != ""` 或 `page > 1` 時，再接上 `"?" + http_build_query(array_filter(["q" => q, "page" => page > 1 ? page : null]))`。
     - `array_filter` 會濾掉 falsy 值（`""`、`"0"`、null），所以 `q = "0"` 而且 `page = 1` 時，`self` 是 `panel + "?"`。這個怪處照樣保留。
   - `hidden(fields)`：每個欄位輸出 `<input type="hidden" name="h(k)" value="h(v)">`，照欄位順序。

6. **POST 動作**（`field(k)`：`$_POST[k]` 是字串才取，否則 `''`）
   - `do == "login"`：303 到 `panel`（另一個分頁已經登入了）。
   - `!hash_equals(csrf, field("csrf"))`：flash `That form was out of date. Try again.`，303 到 `self`。
   - `uid`：
     - `field("uid")` 不是空的、而且每個字元都是 ASCII 數字（`ctype_digit`）時才轉整數，溢位時取 `i64::MAX`，跟 PHP 的 `(int)` 一樣；
     - 否則是 0。
   - 各動作：

   | `do` | 動作 | 結果 |
   |---|---|---|
   | `logout` | `DELETE FROM admin_sessions WHERE token_hash = ?`；送刪除 cookie；audit `admin_logout` 成功 | 303 到 `panel` |
   | `invite` | `admin.invite(field("email"))` | 代碼框：`Invitation for {email}`、code、ttl，說明文字照抄 |
   | `reset` | `by_id(uid)`，找不到就 Invalid `There is no such account.`；`reset_code(u.email)` | 代碼框：`Reset code for {email}`，說明文字照抄 |
   | `suspend` | `suspend(uid)`；flash `Suspended {by_id(uid).email ?? ''} and signed it out everywhere.` | 303 到 `self` |
   | `unsuspend` | `unsuspend(uid)`；flash `{by_id(uid).email ?? 'The account'} can sign in again.` | 303 到 `self` |
   | `signout` | `n = sign_out(uid)`；flash `Signed out of {n} device{n == 1 ? '' : 's'}.` | 303 到 `self` |
   | `delete` | `by_id(uid)`，找不到就 Invalid `There is no such account.`；`!hash_equals(strtolower(email), strtolower(trim(field("confirm"))))` 就 Invalid `Not deleted: type the account's email exactly to confirm.`；`delete(uid)`；flash `Deleted {email} and everything it held.` | 303 到 `self` |
   | 其他 | Invalid `Unknown action.` | |

   - `strtolower` 只轉 ASCII，`trim` 用 PHP 的字元集（`php::trim`）。
   - 錯誤的處理：
     - `AdminError::Invalid(msg)`：flash msg，303 到 `self`；
     - `Db(e)`：交給 pipeline 的 DB 錯誤處理（見下面「回應」）；
     - `Internal`：500 `internal`，跟 PHP 一個未捕捉的非 PDO 例外經過 `api.php` 的 catch 結果相同。
   - `set_flash(text)`：`UPDATE admin_sessions SET flash = ? WHERE token_hash = ?`，值是 `mb_substr(text, 255)`。
   - 代碼框的動作完成後繼續往下產生頁面，回 200。

7. **頁面**
   - `flash` 不是 NULL 時，先記下來，再 `UPDATE admin_sessions SET flash = NULL WHERE token_hash = ?`。
   - 資料：
     - `t = totals()`，`total = count(q)`；
     - `pages = max(1, ceil(total / 50))`，`page = min(page, pages)`；
     - `rows = list(q, 50, (page - 1) * 50)`。
   - HTML 逐字照抄 `admin-panel.php:321-378`：
     1. 頂欄和 `Sign out` 表單；
     2. flash；
     3. 代碼框；
     4. 六個統計數字；
     5. 邀請表單，以及 signup 說明（`open` 或 invite 的文字）；
     6. `Accounts (N)` 標題和搜尋表單（`action` 是 `h(panel)`，不是 `self`）；
     7. 表格：每一列有狀態標籤、建立日期 `substr(created, 0, 10)`、`when_text(max(last_seen, last_login) ?: null)`、profiles、`bytes_text`、動作表單；
     8. 沒有資料時，顯示 `No accounts match.` 或 `No accounts yet.`；
     9. 分頁：`Newer`、`Page x of y`、`Older`，連結是 `h(panel + "?" + http_build_query(array_filter(["q" => q, "page" => p])))`。
   - 動作表單的按鈕：`class` 不是空的才加上 `class` 屬性。
   - 列表的動作：
     - status 是 `active`：`Reset code`、`Sign out everywhere`；
     - 接著：banned 時是 `Unsuspend`，其他狀態是 `Suspend`；
     - 最後是 delete 表單。

### `panel/html.rs`

- `h(s)`：`htmlspecialchars(ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8')`，把 `&`、`<`、`>`、`"`、`'` 分別換成 `&amp;`、`&lt;`、`&gt;`、`&quot;`、`&#039;`。Rust 字串一定是合法 UTF-8，所以 `ENT_SUBSTITUTE` 不會發生作用。
- `admin_page(title, body, nonce)`：外框和 CSS 逐字照抄 `admin-panel.php:88-116`，CSS 放成一個 `const`。
- `bytes_text(b)`：
  - 小於 1024：`{b} B`；
  - 小於 1048576：`{round_1(b / 1024)} KB`；
  - 其他：`{round_1(b / 1048576)} MB`。
- `when_text(ts, now)`：
  - ts 是 None 或 0：`<span class="muted">-</span>`；
  - `s = now - ts`，依區間給文字：小於 120 是 `just now`；小於 7200 是 `{s / 60} min ago`；小於 172800 是 `{s / 3600} h ago`；其他是 `gmdate('Y-m-d')`；
  - 外面包 `<span title="{gmdate('Y-m-d H:i')} UTC">`。
- 有效期限文字：
  - `ttl % 86400 == 0`：`{ttl / 86400} day`，`ttl == 86400` 時不加 `s`，其他加 `s`；
  - 否則：`{ttl / 3600} hours`。
- `number_format(n)`：千分位逗號，放在 `php.rs`。

### `panel/session.rs`：Set-Cookie 格式

格式照 PHP 8.4 `setcookie` 的實際輸出（在測試映像裡跑過）：
```
Set-Cookie: __Host-submarine_admin=<token>; path=/; secure; HttpOnly; SameSite=Strict
Set-Cookie: submarine_admin=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/manage; HttpOnly; SameSite=Strict
```
- 值是空字串時，輸出 `deleted`，加上 `expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0`。
- expires 是 0 時不輸出 expires。
- 值經過 `php::urlencode`。token 只有 hex 字元，所以沒有影響，但只保留這一條路徑。
- `secure` 只在 https 時輸出。

### `php::urlencode` 與 `http_build_query`

- `urlencode`：只保留 `[A-Za-z0-9_.-]`，空白變 `+`，其他字元都編成 `%XX`（大寫 hex）。所以 `*` 變 `%2A`，`~` 變 `%7E`；在測試映像裡實測過：`urlencode("a*b~c d")` 是 `a%2Ab%7Ec+d`。不用 `form_urlencoded::byte_serialize`，因為它不會編碼 `*`。
- `http_build_query`：`k=urlencode(v)` 用 `&` 串接，保留欄位順序。

### 回應

- `Reply.body` 改成 `enum Payload { Json(Value), Html { text, nonce, https } }`。redirect 是 `text` 為空的 `Html`。
- `render()` 依 body 種類套用不同的 header 組。
  - **JSON**：維持現狀。
  - **HTML 與面板的 redirect**：
    - `Content-Type: text/html; charset=utf-8`
    - `Content-Security-Policy: default-src 'none'; style-src 'nonce-{nonce}'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'`
    - `X-Frame-Options: DENY`
    - `X-Content-Type-Options: nosniff`
    - `Referrer-Policy: no-referrer`
    - `Cache-Control: no-store`
    - `X-Robots-Tag: noindex, nofollow`
    - 只有 https 時才加 `Strict-Transport-Security: max-age=63072000`
  - nonce 和 https 由面板放進 Reply。
- redirect 是 303，帶 `Location`，加上上面那組 header，body 是空的。PHP 的 `admin_redirect` 也是在送出那組 header 之後才 exit。
- `set-cookie` 用 append，可以有多行；其他 header 照舊用 insert。
- **面板裡的 DB 錯誤**：跟其他端點一樣轉成 JSON（1020、1205、1213 回 503 `busy`，其他回 500 `internal`）。PHP 的 `sendError` 會蓋掉同名的 header，面板的 header 只有 `X-Robots-Tag` 會留下，所以這個回應另外加 `X-Robots-Tag: noindex, nofollow`。錯誤發生前已經設好的 `Set-Cookie` 不保留，記進 followups 的小差異表。

### `util::docker_gateway()`

- `SUBMARINE_IN_DOCKER` 不是 `"1"`：回 None。
- 是 `"1"`：讀 `/proc/net/route`，交給 `gateway_from_route(text)`，結果用 `OnceLock` 快取，對應 PHP 的 `static`。
- `gateway_from_route(text)`：逐行用空白切欄位，找第一個符合下列條件的行：第 2 欄是 `00000000`，第 3 欄是 8 位 hex 而且不是 `00000000`。把第 3 欄用 `u32::from_str_radix(…, 16)` 轉成數字，再 `to_ne_bytes()` 換成 `Ipv4Addr`（PHP 的 `pack('L')` 用的是主機位元組序）。讀不到檔案或找不到符合的行時回 None。

### `auth::password_verify`

- 以 `$argon2i$` 或 `$argon2id$` 開頭：用 `argon2` crate 的 `PasswordHash::new` 加 `Argon2::default().verify_password`，參數從雜湊本身讀出；解析失敗回 false。
- 其他：照舊用 bcrypt。
- 一樣放進 `spawn_blocking`。
- `needs_rehash` 不變：使用者的雜湊一律由伺服器寫入，都是 bcrypt。

## 第 3 節：測試與驗收

### 第一層：Rust 單元測試（不需要 DB）

- `http::vars`：
  - 名稱轉換：開頭空白、`.` 和空白、`a[b]`、空名稱；
  - 同名時 GET/POST 取最後一個，COOKIE 取第一個；COOKIE 的值做 urldecode；
  - 1000 個變數的上限、6 MB 的 body；
  - multipart 讀一般欄位，略過有 filename 的部分；
  - Content-Type 不是這兩種時沒有欄位。
- `panel::session`：cookie 名稱和路徑的組合；Set-Cookie 字串和上面兩行 PHP 輸出逐字相同。
- `panel::html`：
  - `h()`，包括 `'` 輸出成 `&#039;`；
  - `bytes_text` 的三個區間和整數結果（`2048` 是 `2 KB`）；
  - `when_text` 的四個區間和 0；
  - 有效期限文字（1 day、7 days、48 小時）；
  - `self` 網址，包括 `q = "0"` 變成 `panel + "?"`。
- `panel`：local 和 https 門檻的純函式，涵蓋代理 header、Host 名稱、gateway、`allow_http_local` 各種組合。
- `util::gateway_from_route`：取代 `admin-test.php:56`（第 4 種修改）。案例：
  - 正常的路由表；
  - 沒有預設路由；
  - gateway 是 `00000000`；
  - 欄位格式不對；
  - 位元組序（`0101A8C0` 是 `192.168.1.1`）。
  另外測 `SUBMARINE_IN_DOCKER` 沒設時 `docker_gateway()` 回 None。
- `auth::password_verify`：
  - 測試資料用測試映像裡的 PHP 8.4（已確認有編進 argon2）產生：`password_hash(…, PASSWORD_ARGON2I)` 和 `PASSWORD_ARGON2ID` 各一個，寫死在測試裡；
  - 驗證對的密碼回 true、錯的密碼回 false、格式壞掉的 argon2 字串回 false。
- `php::urlencode`、`http_build_query`、`number_format`、`strtolower`。

### 第二層：DB 整合測試（設了 `SUBMARINE_TEST_DB_URL` 才跑）

- `admin::totals()`：寫入已知的使用者（三種 status）、個人紀錄和分享紀錄，再比對各項數字。
- CLI 抽出共用模組後的回歸，由對照測試 `admin-cli-test` 負責。

### 第三層：對照測試

- `tests/parity/admin-test.php`：
  - 刪掉第 56 行的 `dockerGateway` 檢查（第 4 種修改）；
  - 第 2 行的註解改成說明它已在預設清單中；
  - 其他斷言不動。
- `tests/parity/run.sh`：預設清單加入 `admin-test`。
- `tests/parity/README.md`：記錄上面的修改；第 3 種修改裡「第二期再啟用」的說法跟著更新；預設清單改成 9 個套件。

### 文件

- `CLAUDE.md`：
  - 刻意不同之處第 5 項擴大到面板的 HTML 文字；
  - 加註 POST 表單的解析（urlencoded 和 multipart，6M，1000 個變數）；
  - argon2 列為 1:1 支援。
- `docs/superpowers/phase1-followups.md`：
  - 刪掉「Before phase 2」的兩項；
  - 小差異表新增兩列：
    - 面板 DB 錯誤時，先前設定的 Set-Cookie 不保留；
    - multipart 的邊界情況依 multer。

### 驗收標準

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（有開 dev DB）全部通過。
- `scripts/parity.sh` 全部 9 個套件（包含 `admin-test`）連續兩次 `ALL SUITES PASS`。
- `grep -E '[0-9a-f]{48}' target/parity/server.log` 沒有輸出。
- 會量時間的檢查（例如「refused tries are answered at once」要在 450 ms 內）在負載低的機器上能穩定通過。

### 開發方式

在 `phase2-admin-panel` branch 上開發，採 TDD：先寫單元測試，或找到對應的對照斷言，確認它失敗，再實作。完成後由使用者決定怎麼合併。
