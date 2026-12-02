<?php
// The harness itself: the server starts, takes new settings, refuses bad ones; the command line runs.
//   php tests/parity/harness-test.php
declare(strict_types=1);
require __DIR__ . '/lib.php';

section('the server answers');
$r = req('GET', '/health');
check('/health', [$r['code'], $r['json']['ok'] ?? null], [200, true]);

section('new settings mean a restart');
setConfig(['base_path' => '/submarine']);
check('/submarine/health after setConfig', req('GET', '/submarine/health')['code'], 200);
check('/health is outside the base path now', req('GET', '/health')['code'], 404);
restoreConfig();
check('/health after restoreConfig', req('GET', '/health')['code'], 200);

section('bad settings: no start');
[$rc, $err] = expectStartFailure(['security' => ['token_pepper' => 'short']]);
check('exit 1, and the problem is printed', [$rc, str_contains($err, 'SUBMARINE_TOKEN_PEPPER')], [1, true]);
check('the normal server is back', req('GET', '/health')['code'], 200);

section('the command line');
[$rc, $out] = bin_run(['migrate']);
check('migrate', [$rc, str_contains($out, 'Database ready')], [0, true]);

done();
