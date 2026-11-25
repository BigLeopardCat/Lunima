param(
    [Parameter(Mandatory = $true)]
    [Uri]$Origin,
    [ValidateRange(1, 65535)]
    [int]$Port = 8931
)
$ErrorActionPreference = 'Stop'
if (-not $Origin.IsAbsoluteUri -or $Origin.Scheme -notin 'http', 'https' -or
    $Origin.UserInfo -or $Origin.PathAndQuery -ne '/' -or $Origin.Fragment) {
    throw 'Enter a website origin such as https://example.org.'
}
$runner = Get-Command 'npx.cmd' -CommandType Application -ErrorAction SilentlyContinue
if (-not $runner) { throw 'Install Node.js with npm to start Playwright MCP.' }
$source = $Origin.GetLeftPart([UriPartial]::Authority)
Write-Host "Playwright MCP endpoint  http://127.0.0.1:$Port/mcp"
Write-Host "Website origin           $source"
& $runner.Source --yes '@playwright/mcp@0.0.86' --config (Join-Path $PSScriptRoot 'playwright-mcp.json') --host 127.0.0.1 --port $Port --isolated --allowed-origins $source --snapshot-mode none --codegen none --no-webmcp
exit $LASTEXITCODE
