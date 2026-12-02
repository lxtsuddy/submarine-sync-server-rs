<?php
declare(strict_types=1);
require __DIR__ . '/toml.php';
$php = (string) getenv('SUBMARINE_CONFIG_FILE');
write_toml_for($php, $php . '.toml', (string) (getenv('SUBMARINE_TEST_URL') ?: 'http://127.0.0.1:18120'));
