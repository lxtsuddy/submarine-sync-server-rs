# 在 k3s 單機上部署，由 Caddy 負責 HTTPS

這份文件說明如何在一台機器上的 k3s 部署 Submarine sync server。Caddy 放在最前面，負責 HTTPS 憑證，並透過 Service 的叢集網域把請求轉給伺服器。所有 Kubernetes 物件都在同一個檔案 [`deployment.yml`](deployment.yml) 裡：

| 物件 | 用途 |
|---|---|
| Namespace `submarine-sync` | 下面所有物件都放在這裡 |
| Secret `submarine-sync-secrets` | 資料庫密碼、token pepper、SMTP 密碼、管理面板的密碼雜湊 |
| ConfigMap `submarine-sync-config` | 其他設定（README 的〈Settings〉表格） |
| StatefulSet + Service `mariadb` | 叢集內的 MariaDB 11.4，5 GiB 的 volume |
| Deployment + Service `submarine-sync-server` | 伺服器本身，監聽 8080；init container 會先建好資料表 |
| CronJob `submarine-sync-server-cron` | 每小時一次的清理 |

它的內容和 `deploy/kubernetes/overlays/with-mariadb` 相同，差別只有兩點：多了 Secret，以及 `SUBMARINE_TRUSTED_PROXIES` 設為 k3s 預設的 Pod 網段 `10.42.0.0/16`。

## 前提

- **Caddy 跑在 k3s 裡**（Deployment 或 DaemonSet，用 `hostNetwork` 或 `hostPort` 佔用 80 和 443 埠）。`*.svc.cluster.local` 只有在叢集內才解析得到。
  - Caddy 用 `hostNetwork: true` 時，Pod 還要設 `dnsPolicy: ClusterFirstWithHostNet`，否則它用的是主機的 DNS，查不到 svc 網域。
  - 如果 Caddy 是直接裝在主機上，就要讓主機的解析器把 `cluster.local` 轉給 CoreDNS（`kubectl -n kube-system get svc kube-dns` 可以查到它的 ClusterIP）。也可以改用 Service 的 ClusterIP。這兩種情況下，伺服器看到的來源位址都在 `10.42.0.0/16` 內，所以 `deployment.yml` 不用改。
- **k3s 的 Traefik 要關掉**，Caddy 才能使用 80 和 443。安裝時加 `--disable traefik`，或在 `/etc/rancher/k3s/config.yaml` 寫 `disable: [traefik]` 再重啟 k3s。
- **網域名稱**（下面用 `sync.example.com`）的 DNS 指向這台機器，80 和 443 埠可以從網際網路連進來。主機商有自己的防火牆或安全群組的話，那邊也要開。
- **Caddy 必須取得正式憑證**，例如 Let's Encrypt（Caddy 預設會自動申請）。Submarine 用戶端只允許 `localhost` 使用 `http://`，也不接受自簽憑證或私有 CA 簽發的憑證，所以不能用 Caddy 的 `tls internal`。
- k3s 預設的 StorageClass `local-path` 就能滿足 MariaDB 的 volume。資料放在主機的 `/var/lib/rancher/k3s/storage/` 下。
- 先用下面的指令確認 Pod 網段：

  ```sh
  kubectl get nodes -o jsonpath='{.items[*].spec.podCIDR}'
  ```

  輸出應該是 `10.42.0.0/24` 之類，整段就是 `10.42.0.0/16`。如果你的 k3s 用了別的 `--cluster-cidr`，請把 `deployment.yml` 裡的 `SUBMARINE_TRUSTED_PROXIES` 改成那一段。

映像檔有 amd64 和 arm64 兩種。

## 1. 取得檔案

把這個 repo 的 `deploy/kubernetes/examples/k3s-caddy/deployment.yml` 複製到 k3s 主機上的一個私人資料夾，例如 `~/submarine-sync/`。下面的指令都在這個資料夾裡執行。

這個檔案推上 GitHub 的 master 之後，也可以直接下載：

```sh
mkdir -p ~/submarine-sync && cd ~/submarine-sync
curl -fsSLO https://raw.githubusercontent.com/lxtsuddy/submarine-sync-server-rs/master/deploy/kubernetes/examples/k3s-caddy/deployment.yml
```

## 2. 填入機密

用下面的指令填入三個必填值。它只會替換還是空字串的值，所以重複執行也不會覆蓋已經填好的值：

```sh
sed -i \
  -e "s|^  SUBMARINE_DB_PASSWORD: \"\"|  SUBMARINE_DB_PASSWORD: \"$(openssl rand -hex 24)\"|" \
  -e "s|^  MARIADB_ROOT_PASSWORD: \"\"|  MARIADB_ROOT_PASSWORD: \"$(openssl rand -hex 24)\"|" \
  -e "s|^  SUBMARINE_TOKEN_PEPPER: \"\"|  SUBMARINE_TOKEN_PEPPER: \"$(openssl rand -hex 32)\"|" \
  deployment.yml
chmod 600 deployment.yml
grep -A12 '^kind: Secret' deployment.yml     # 確認三個值都已填好
```

注意事項：

- 填好之後，這個檔案就含有機密。不要 commit，也不要放在別人讀得到的地方。
- **`SUBMARINE_TOKEN_PEPPER` 之後絕對不能更改**，一改所有裝置都會被登出。備份時要和資料庫一起保存。
- 漏填時，系統不會悄悄用空值跑起來，而是直接報錯：
  - 伺服器會在 init container 拒絕啟動，並說明是哪一項設定有問題。
  - MariaDB 沒有 root 密碼時不會初始化。

其他設定（註冊方式、郵件、配額等）在同一個檔案的 ConfigMap 裡，每一項都有註解。完整說明見 README 的〈Settings〉。

## 3. 部署

```sh
kubectl apply -f deployment.yml
kubectl -n submarine-sync rollout status statefulset/mariadb
kubectl -n submarine-sync rollout status deploy/submarine-sync-server
kubectl -n submarine-sync get pods
```

`mariadb-0` 和 `submarine-sync-server-…` 都應該是 `Running`。伺服器 Pod 卡在 `Init` 時，查看 init container 的 log：

```sh
kubectl -n submarine-sync logs deploy/submarine-sync-server -c migrate
```

設定有錯時，伺服器會列出每一項問題並拒絕啟動。第一次部署時，它會先等 MariaDB 初始化完成，最多等 90 秒。

## 4. 設定 Caddy

在 Caddyfile 加入：

```caddyfile
sync.example.com {
	reverse_proxy submarine-sync-server.submarine-sync.svc.cluster.local:8080
}
```

然後重新載入 Caddy。以下都不需要額外設定：

- **請求大小**：同步請求最大 4 MB（gzip 解開後也是），Caddy 預設不限制請求大小。
- **`X-Forwarded-For` 和 `X-Forwarded-Proto`**：Caddy 的 `reverse_proxy` 預設就會送這兩個標頭，而且不採信用戶端自己送來的同名標頭。伺服器採信它們的條件是：連線來自 `SUBMARINE_TRUSTED_PROXIES` 內的位址。
  - 伺服器靠 `X-Forwarded-For` 判斷用戶端 IP，用於速率限制。
  - 伺服器靠 `X-Forwarded-Proto: https` 判斷連線是否為 HTTPS，管理面板只在 HTTPS 下開啟。
- **gzip**：伺服器會自己處理同步請求的壓縮。Caddy 不要對這個站台設定 `encode`，也不必設定。

如果 Caddy 前面還有一層代理或 CDN（例如 Cloudflare），要在 Caddy 的全域設定 `servers { trusted_proxies static … }` 裡加入那一層的位址，否則所有人看起來都會是 CDN 的 IP。

## 5. 檢查

```sh
curl https://sync.example.com/health
kubectl -n submarine-sync exec deploy/submarine-sync-server -- submarine-sync-server admin check
```

`/health` 應該回傳 `{"ok":true,"time":…}`。

`admin check` 會檢查設定和資料庫，並列出最近一小時的用戶端位址。請先從外部（例如手機的行動網路）連幾次，再看這份清單：

- 應該看到真正的外部 IP。
- 清單裡也會有 `10.42.0.1`，那是 kubelet 對 `/health` 的 readiness 檢查，屬於正常現象。
- 如果外部連線也全部顯示成同一個 `10.42.x.x` 或節點 IP，表示 Caddy 拿不到真正的來源位址，所有使用者會共用同一份速率限制。常見原因是 Caddy 透過 `LoadBalancer` Service（k3s 的 ServiceLB）對外提供服務，而沒有設 `externalTrafficPolicy: Local`。改用 `hostNetwork` 或 `hostPort` 也可以解決。

伺服器的 access log（`kubectl -n submarine-sync logs deploy/submarine-sync-server`）記的是 TCP 連線的來源，也就是 Caddy 的位址，不是用戶端 IP。要看用戶端 IP，請用 `admin check`，或看 Caddy 自己的 log。

## 6. 建立邀請碼

預設是 `SUBMARINE_SIGNUP=invite`，而且沒有設定郵件，所以邀請碼會直接印在終端機上：

```sh
kubectl -n submarine-sync exec -it deploy/submarine-sync-server -- submarine-sync-server admin invite you@example.com
```

其他帳號指令都用同樣的方式執行：`list`、`reset-code`、`suspend`、`unsuspend`、`signout`、`delete`。說明見 README 的〈Accounts and invitations〉。

## 7. 讓 Submarine 用戶端改用這台伺服器

用戶端不需要任何修改，但版本要有「Sync server」設定，例如 0.5 beta 或更新的版本。

1. 打開 **Cloud sync**，在 **Sync server** 選 **Change**，輸入 `https://sync.example.com` 並儲存。App 會先檢查 `/health`。
2. 選 **Have a verify token? Continue verifying**，貼上第 6 步的邀請碼，再設定密碼。
3. 其他裝置填同一個伺服器網址，用同一組 email 和密碼登入。

原本同步在其他伺服器上的個人 profile，App 會提議搬到目前使用的伺服器。分享出去的 profile 則留在原本分享時所在的伺服器。

## Web 管理面板（選用）

1. 產生密碼雜湊，輸入兩次密碼：

   ```sh
   kubectl run submarine-hash --rm -it --restart=Never --image=ghcr.io/lxtsuddy/submarine-sync-server-rs:1.0.0 -- submarine-sync-server admin hash-password
   ```

2. 把輸出中單引號裡的字串填進 `deployment.yml` 的 `SUBMARINE_ADMIN_PASSWORD_HASH`，並把 `SUBMARINE_ADMIN_PATH` 改成別人猜不到的路徑，例如 `/admin-` 加上 `openssl rand -hex 8` 的輸出。Caddy 會轉發所有路徑，面板的路徑也包括在內。
3. 套用並重啟（見下一節）。
4. 打開 `https://sync.example.com/<你的路徑>`。`SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL` 保持空白：經過 Caddy 時，伺服器會從 `X-Forwarded-Proto` 知道這是 HTTPS 連線。

## 修改設定

伺服器只在啟動時讀一次設定。修改 `deployment.yml` 之後：

```sh
kubectl apply -f deployment.yml
kubectl -n submarine-sync rollout restart deploy/submarine-sync-server
```

## 備份與還原

備份是一致的快照，不需要停止伺服器：

```sh
kubectl -n submarine-sync exec statefulset/mariadb -- sh -c 'MYSQL_PWD="$MARIADB_ROOT_PASSWORD" exec mariadb-dump -uroot --single-transaction --quick --skip-lock-tables --default-character-set=utf8mb4 submarine' > submarine-backup-$(date +%F).sql
```

把 `deployment.yml`（裡面有 token pepper）和備份放在一起，並定期複製到別台機器。少了 pepper，資料還在，但所有裝置都要重新登入。

還原時，先停止伺服器和清理工作，還原後再啟動：

```sh
kubectl -n submarine-sync scale deploy/submarine-sync-server --replicas=0
kubectl -n submarine-sync patch cronjob submarine-sync-server-cron -p '{"spec":{"suspend":true}}'
kubectl -n submarine-sync exec -i statefulset/mariadb -- sh -c 'MYSQL_PWD="$MARIADB_ROOT_PASSWORD" exec mariadb -uroot submarine' < submarine-backup.sql
kubectl -n submarine-sync patch cronjob submarine-sync-server-cron -p '{"spec":{"suspend":false}}'
kubectl -n submarine-sync scale deploy/submarine-sync-server --replicas=1
```

## 升級

映像檔版本在 `deployment.yml` 裡出現三次：`migrate`、`app` 和 `cron`。例如升到 1.2.3：

```sh
sed -i 's|submarine-sync-server-rs:1.0.0|submarine-sync-server-rs:1.2.3|g' deployment.yml
kubectl apply -f deployment.yml
```

init container 會自動更新資料表。升級前先做一次備份。新版本的 `deployment.yml` 如果有其他改動，看 release notes，或和 repo 的 `deploy/kubernetes` 比對。
