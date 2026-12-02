<?php
// The Rust server's settings: a PHP settings array written as TOML.
declare(strict_types=1);

function toml_value($v): string
{
    if (is_bool($v)) return $v ? 'true' : 'false';
    if (is_int($v)) return (string) $v;
    if (is_float($v)) return is_finite($v) ? var_export($v, true) : '0';
    if (is_array($v)) return '[' . implode(', ', array_map('toml_value', array_values($v))) . ']';
    return json_encode((string) $v, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
}

function toml_of(array $a, string $prefix = ''): string
{
    $out = '';
    $tables = [];
    foreach ($a as $k => $v) {
        if (is_array($v) && $v !== [] && !array_is_list($v)) {
            $tables[$k] = $v;
            continue;
        }
        $out .= json_encode((string) $k) . ' = ' . toml_value($v) . "\n";
    }
    foreach ($tables as $k => $v) {
        $name = ($prefix === '' ? '' : $prefix . '.') . json_encode((string) $k);
        $out .= "\n[$name]\n" . toml_of($v, $name);
    }
    return $out;
}

/** The PHP settings file as TOML for the server, listening where the tests send requests. */
function write_toml_for(string $phpFile, string $tomlFile, string $base): void
{
    $arr = require $phpFile;
    $u = parse_url($base);
    $arr['listen'] = ($u['host'] ?? '127.0.0.1') . ':' . ($u['port'] ?? 80);
    $tmp = $tomlFile . '.tmp-' . bin2hex(random_bytes(4));
    file_put_contents($tmp, toml_of($arr));
    chmod($tmp, 0600);
    rename($tmp, $tomlFile);
}
