<?php
// The admin command line (the panel is phase 2: admin-test.php).
//   php tests/parity/admin-cli-test.php
declare(strict_types=1);
require __DIR__ . '/lib.php';

wipe();
[$rc, $out] = cli('invite', 'bob@stage.test');
check('an invitation from the command line', [$rc, str_contains($out, 'Invitation for bob@stage.test')], [0, true]);

section('invitations at one moment: no deadlock');
$invited = fn (string $like) => [
    (int) one('SELECT COUNT(*) FROM users WHERE email LIKE ? AND status = "pending"', [$like]),
    (int) one('SELECT COUNT(*) FROM verify_tokens v JOIN users u ON u.id = v.user_id WHERE u.email LIKE ? AND v.purpose = "invite"', [$like]),
];
$procs = [];
foreach (range(1, 8) as $i) {
    $p = proc_open([BIN, 'admin', 'invite', "many-$i@stage.test"], [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, server_env());
    $procs[] = [$p, $pipes];
}
$rcs = [];
foreach ($procs as [$p, $pipes]) {
    stream_get_contents($pipes[1]);
    $err = trim((string) stream_get_contents($pipes[2]));
    if ($err !== '') echo 'invite stderr: ' . substr($err, 0, 200) . "\n";
    $rcs[] = proc_close($p);
}
check('the command line, eight at once: all succeed', [$rcs, $invited('many-%')], [array_fill(0, 8, 0), [8, 8]]);

section('the command line');
[$rc, $out] = cli('check');
check('check', [$rc, str_contains($out, 'Settings: OK'), str_contains($out, 'Database: OK'), str_contains($out, 'Password check (bcrypt cost ')], [0, true, true, true]);
// It measures the costliest hash an account still has, not only today's cost.
$pdo->prepare('INSERT INTO users (email, password_hash, status) VALUES (?, ?, "active")')
    ->execute(['cost13@stage.test', password_hash('cost 13 password', PASSWORD_BCRYPT, ['cost' => 13])]);
[$rc, $out] = cli('check');
check('check measures a cost-13 hash an account still has', str_contains($out, 'Password check (bcrypt cost 13)'), true);
$pdo->prepare('DELETE FROM users WHERE email = ?')->execute(['cost13@stage.test']);
[$rc, $out] = cli('list');
check('list', [$rc, str_contains($out, 'bob@stage.test')], [0, true]);
[$rc, $out] = cli('list', 'zzz-nobody');
check('list with a filter that matches nothing', [$rc, trim($out)], [0, 'No accounts.']);
$c = mkuser('carol@stage.test');
[$rc, $out] = cli('signout', 'carol@stage.test');
check('signout', [$rc, api($c, 'GET', '/sync/profiles')['code']], [0, 401]);
[$rc, $out] = cli('delete', 'carol@stage.test', '--yes');
check('delete --yes', [$rc, (int) one('SELECT COUNT(*) FROM users WHERE email = ?', ['carol@stage.test'])], [0, 0]);
[$rc, $out] = cli('delete', 'nobody@stage.test', '--yes');
check('delete of an unknown account', $rc, 1);
[$rc, $out] = cli('unknown-command');
check('an unknown command', $rc, 2);
[$rc, $out] = cli('suspend');
check('no email given', [$rc, str_contains($out, 'Give the email')], [1, true]);
[$rc, $out] = bin_run(['admin', 'hash-password'], "a long admin password\na long admin password\n");
preg_match("/SUBMARINE_ADMIN_PASSWORD_HASH='([^']+)'/", $out, $m);
check('hash-password prints a hash that matches', password_verify('a long admin password', $m[1] ?? ''), true);
[$rc, $out] = bin_run(['admin', 'hash-password'], "short\nshort\n");
check('a short admin password is refused', [$rc, str_contains($out, '12 characters')], [1, true]);
foreach (['bin/admin.php', 'bin/cron.php', 'bin/migrate.php'] as $f) {
    $r = req('GET', '/' . $f);
    check("$f over HTTP: never run (it is outside public/)", $r['code'], 404);
}
$out = []; $rc = 0;
[$rc, $o] = bin_run(['cron']); $out = explode("\n", $o);
check('cron runs', [$rc, str_contains(implode("\n", $out), 'expired sign-ins:')], [0, true]);
$pid = mkpending('stale@stage.test');
$pdo->prepare('UPDATE users SET created_at = NOW() - INTERVAL 8 DAY WHERE id = ?')->execute([$pid]);
[$rc, $o] = bin_run(['cron']); $out = explode("\n", $o);
check('cron removes a sign-up never finished after a week', (int) one('SELECT COUNT(*) FROM users WHERE id = ?', [$pid]), 0);
// A large backlog of anonymous failures goes in batches, all of it.
$old = time() - 8 * 86400;
$mark = '198.51.100.77';
for ($i = 0; $i < 12; $i++) {
    $pdo->exec('INSERT INTO auth_events (user_id, ip_address, event, success, created_at) VALUES '
        . implode(',', array_fill(0, 1000, "(NULL, '$mark', 'login', 0, $old)")));
}
$pdo->prepare('INSERT INTO auth_events (user_id, ip_address, event, success, created_at) VALUES (NULL, ?, "login", 0, ?)')->execute([$mark, time()]);
$pdo->prepare('INSERT INTO auth_events (user_id, ip_address, event, success, created_at) VALUES (?, ?, "login", 0, ?)')->execute([424242, $mark, $old]);
$out = []; $rc = 0;
[$rc, $o] = bin_run(['cron']); $out = explode("\n", $o);
preg_match('/old failures of no account: (\d+)/', implode("\n", $out), $m);
check('cron clears 12000 old anonymous failures in batches', [$rc, (int) ($m[1] ?? -1)], [0, 12000]);
check('a recent anonymous failure and an account\'s own stay', [
    (int) one('SELECT COUNT(*) FROM auth_events WHERE ip_address = ? AND user_id IS NULL', [$mark]),
    (int) one('SELECT COUNT(*) FROM auth_events WHERE ip_address = ? AND user_id IS NOT NULL', [$mark])], [1, 1]);
$pdo->prepare('DELETE FROM auth_events WHERE ip_address = ?')->execute([$mark]);
$out = []; $rc = 0;
[$rc, $o] = bin_run(['migrate']); $out = explode("\n", $o);
check('migrate runs again without harm', [$rc, str_contains(implode("\n", $out), 'Database ready')], [0, true]);
check('shared_records has idx_writer (account deletion looks records up by their last writer)', (int) one(
    'SELECT COUNT(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = "shared_records" AND INDEX_NAME = "idx_writer"'), 1);

done();
