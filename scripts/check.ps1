param([switch]$Desktop)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    cargo fmt --all --check
    if ($LASTEXITCODE -ne 0) { throw 'Formatting differs. Run cargo fmt --all.' }

    cargo check --locked -p lunima-core
    if ($LASTEXITCODE -ne 0) { throw 'Standalone core check failed.' }

    cargo clippy --locked --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw 'Clippy failed.' }

    cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
    if ($Desktop) {
        & (Join-Path $PSScriptRoot 'desktop.ps1') -BuildOnly
        cargo clippy --locked -p lunima-desktop --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw 'Desktop Clippy failed.' }
        cargo test --locked -p lunima-desktop --bin lunima-desktop
        if ($LASTEXITCODE -ne 0) { throw 'Desktop integration tests failed.' }
        npm run test:desktop --prefix apps/desktop
        if ($LASTEXITCODE -ne 0) { throw 'Desktop UI smoke test failed.' }
        $messages = cargo test --locked -p lunima-local --test api_only --no-run --message-format=json
        if ($LASTEXITCODE -ne 0) { throw 'Building the plugin review fixture failed.' }
        $worker = $messages | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.target.name -eq 'api_only' -and $_.executable } |
            Select-Object -Last 1 -ExpandProperty executable
        if (!$worker) { throw 'Could not locate the plugin review fixture.' }
        node apps/desktop/tests/plugin-review.mjs $worker
        if ($LASTEXITCODE -ne 0) { throw 'Desktop plugin review test failed.' }
        $messages = cargo test --locked -p lunima-desktop --bin lunima-desktop --no-run --message-format=json
        if ($LASTEXITCODE -ne 0) { throw 'Building the QQ inbox fixture failed.' }
        $inboxWorker = $messages | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.target.name -eq 'lunima-desktop' -and $_.executable } |
            Select-Object -Last 1 -ExpandProperty executable
        if (!$inboxWorker) { throw 'Could not locate the QQ inbox fixture.' }
        node apps/desktop/tests/qq-inbox-chat.mjs target/debug/lunima-desktop.exe $inboxWorker target/qq-inbox-qa
        if ($LASTEXITCODE -ne 0) { throw 'Desktop QQ inbox and owner finding test failed.' }
    }
} finally {
    Pop-Location
}
