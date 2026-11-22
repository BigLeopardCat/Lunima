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
    }
} finally {
    Pop-Location
}
