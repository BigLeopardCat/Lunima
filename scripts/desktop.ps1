param(
    [string]$Workspace,
    [switch]$Release,
    [switch]$BuildOnly
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    if (-not (Test-Path -LiteralPath 'apps/desktop/node_modules/.package-lock.json')) {
        npm ci --prefix apps/desktop --no-fund --no-audit
        if ($LASTEXITCODE -ne 0) { throw 'Installing desktop dependencies failed.' }
    }
    npm run build --prefix apps/desktop
    if ($LASTEXITCODE -ne 0) { throw 'Building the frontend failed.' }
    $flags = @('build', '--locked', '-p', 'lunima-desktop')
    $profile = 'debug'
    if ($Release) { $flags += '--release'; $profile = 'release' }
    & cargo @flags
    if ($LASTEXITCODE -ne 0) { throw 'Building the desktop host failed.' }
    $binary = Join-Path $repo "target/$profile/lunima-desktop.exe"
    if ($BuildOnly) { Write-Output $binary }
    elseif ($Workspace) { & $binary --workspace $Workspace }
    else { & $binary }
} finally { Pop-Location }
