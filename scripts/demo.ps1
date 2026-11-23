param([string]$ExecutablePath)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$previousEncoding = [Console]::OutputEncoding
$utf8 = [Text.UTF8Encoding]::new($false)

function Invoke-Lunima {
    $lines = & $ExecutablePath --workspace $runRoot @args
    if ($LASTEXITCODE -ne 0) { throw "lunima $($args[0]) failed (exit $LASTEXITCODE)" }
    $lines -join "`n"
}

if ($ExecutablePath) { $ExecutablePath = (Resolve-Path -LiteralPath $ExecutablePath).Path }
Push-Location $projectRoot
try {
    # Windows PowerShell uses the console code page to decode native stdout.
    [Console]::OutputEncoding = $utf8
    if (-not $ExecutablePath) {
        cargo build --locked
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
        $ExecutablePath = Join-Path $projectRoot 'target\debug\lunima.exe'
    }
    $runRoot = Join-Path ([IO.Path]::GetTempPath()) ('lunima-demo-' + [guid]::NewGuid())
    New-Item -ItemType Directory -Path $runRoot | Out-Null
    $executor = Start-Process -FilePath $ExecutablePath -ArgumentList @('--workspace', ('"' + $runRoot + '"'), 'demo-serve') -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $runRoot 'executor.log') -RedirectStandardError (Join-Path $runRoot 'executor-error.log')
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while (-not (Test-Path -LiteralPath (Join-Path $runRoot 'endpoint.json'))) {
            if ($executor.HasExited) { throw 'executor exited; inspect executor-error.log' }
            if ([DateTime]::UtcNow -gt $deadline) { throw 'executor startup timeout' }
            Start-Sleep -Milliseconds 50
        }
        $receipt = (Invoke-Lunima submit --command-id demo-001) | ConvertFrom-Json
        # The submit process has exited. The executor continues without a client.
        do {
            Start-Sleep -Milliseconds 100
            $snapshotJson = Invoke-Lunima show $receipt.task
            $snapshot = $snapshotJson | ConvertFrom-Json
            if ($snapshot.state -eq 'failed') { throw $snapshot.problem }
            if ([DateTime]::UtcNow -gt $deadline) { throw 'task completion timeout' }
        } while ($snapshot.state -ne 'completed')
        $retry = (Invoke-Lunima submit --command-id demo-001) | ConvertFrom-Json
        if ($retry.task -cne $receipt.task -or $snapshot.id -cne $receipt.task) { throw 'task ID mismatch' }
        $eventsJson = Invoke-Lunima events $receipt.task
        $events = $eventsJson | ConvertFrom-Json
        $lastEvent = $events[-1]
        if ($lastEvent.kind -ne 'completed' -or $lastEvent.sequence -ne $snapshot.cursor -or $lastEvent.detail -cne $snapshot.artifact) {
            throw 'completion event does not match the task snapshot'
        }
        [IO.File]::WriteAllText((Join-Path $runRoot 'snapshot.json'), "$snapshotJson`n", $utf8)
        [IO.File]::WriteAllText((Join-Path $runRoot 'events.json'), "$eventsJson`n", $utf8)
        Write-Output ('Workspace: ' + $runRoot)
        Write-Output ('Task: ' + $receipt.task)
        Write-Output ('Status: {0} ({1} events, cursor {2})' -f $snapshot.state, $events.Count, $snapshot.cursor)
        Write-Output ('Draft: ' + $snapshot.artifact)
        Get-Content -LiteralPath $snapshot.artifact -Encoding utf8
    } finally {
        if (-not $executor.HasExited) { Stop-Process -Id $executor.Id }
        $executor.WaitForExit()
    }
} finally {
    [Console]::OutputEncoding = $previousEncoding
    Pop-Location
}
