#!/bin/sh
# Makes the admin panel's golden pages from the PHP panel's own code (src/admin-panel.php at
# 8fcd6f5): its helpers (lines 83-137) and its page code (lines 321-378), run on fixed data.
#   src/panel/testdata/make.sh [PHP repo]     (needs docker and the parity runner image)
set -eu
php_repo=${1:-/home/suddy/submarine-sync-server}
rev=$(git -C "$php_repo" rev-parse HEAD 2>/dev/null) || rev=
case $rev in 8fcd6f5*) ;; *) echo "make.sh: $php_repo is not at 8fcd6f5 (got '${rev:-no git repo}')" >&2; exit 1 ;; esac
git -C "$php_repo" diff --quiet HEAD -- src/admin-panel.php || { echo "make.sh: $php_repo/src/admin-panel.php has local changes" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
panel=$php_repo/src/admin-panel.php
gen=$(mktemp)
page_code() {
  # The page code, writing the page to $out instead of sending it.
  sed -n 321,378p "$panel"
  echo 'file_put_contents($out, page_of($html));'
}
{
  echo '<?php'
  sed -n 83,137p "$panel" | sed 's/): never$/): void/; s/^    exit;$//'
  cat <<'PHP'
function page_of(string $html): string { ob_start(); admin_page('Submarine sync: admin', $html, 'bm9uY2Uw/+=='); return ob_get_clean(); }
$hidden = static fn (array $f): string => implode('', array_map(
    static fn ($k, $v) => '<input type="hidden" name="' . h((string) $k) . '" value="' . h((string) $v) . '">', array_keys($f), $f));
$panel = '/sub/manage';
$csrf = str_repeat('c', 64);
$now = 1000000000;

// login.html: the sign-in page with an error.
$out = '/out/login.html';
file_put_contents($out, page_of('<div class="card login"><h1>Submarine sync</h1><p class="muted">Admin panel</p>'
    . '<div class="flash err">' . h('Wrong password.') . '</div>'
    . '<form method="post" action="' . h($panel) . '"><input type="hidden" name="do" value="login">'
    . '<label for="pw">Admin password</label><input id="pw" type="password" name="password" autocomplete="current-password" autofocus required>'
    . '<button class="primary" type="submit">Sign in</button></form></div>'));

// dashboard.html: a flash, a code box, three accounts, page 2 of 3.
$out = '/out/dashboard.html';
$q = '0';
$page = 2;
$self = $panel . ($q !== '' || $page > 1 ? '?' . http_build_query(array_filter(['q' => $q, 'page' => $page > 1 ? $page : null])) : '');
$flash = "Deleted <b>x'y\"@z.test</b> & everything it held.";
$codeBox = ['Invitation for bob@stage.test', str_repeat('ab', 24), 604800, 'In Submarine: Cloud sync, set the sync server to this one, choose "Have a verify token? Continue verifying", paste the code, then choose a password.'];
$config = ['signup' => 'invite'];
$t = ['accounts' => ['active' => 1234, 'pending' => 5, 'banned' => 0], 'profiles' => 1, 'shares' => 1000, 'records' => 1234567, 'bytes' => 1536];
$total = 120;
$pages = 3;
$rows = [
  ['id' => 7, 'email' => "x'\"><img src=x onerror=alert(1)>@evil.test", 'status' => 'active', 'created' => '2026-12-01 10:11:12', 'last_login' => 999990000, 'last_seen' => 999999950, 'profiles' => 2, 'bytes' => 1000],
  ['id' => 6, 'email' => 'p@stage.test', 'status' => 'pending', 'created' => '2026-11-30 00:00:00', 'last_login' => null, 'last_seen' => null, 'profiles' => 0, 'bytes' => 0],
  ['id' => 5, 'email' => 'b@stage.test', 'status' => 'banned', 'created' => '2026-01-02 03:04:05', 'last_login' => 990000000, 'last_seen' => null, 'profiles' => 1, 'bytes' => 2097152],
];
PHP
  page_code
  cat <<'PHP'

// dashboard-empty.html: no accounts match, open sign-up, no flash, no code, one page.
$out = '/out/dashboard-empty.html';
$q = 'zz';
$page = 1;
$self = $panel . ($q !== '' || $page > 1 ? '?' . http_build_query(array_filter(['q' => $q, 'page' => $page > 1 ? $page : null])) : '');
$flash = null;
$codeBox = null;
$config = ['signup' => 'open'];
$t = ['accounts' => ['active' => 0, 'pending' => 0, 'banned' => 0], 'profiles' => 0, 'shares' => 0, 'records' => 0, 'bytes' => 0];
$total = 0;
$pages = 1;
$rows = [];
PHP
  page_code
} > "$gen"
docker run --rm -u "$(id -u):$(id -g)" -v "$gen:/gen.php:ro" -v "$here:/out" submarine-parity-runner:latest php /gen.php
rm -f "$gen"
