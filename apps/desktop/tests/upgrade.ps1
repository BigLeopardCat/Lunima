param(
    [Parameter(Mandatory)][string]$PreviousSource,
    [Parameter(Mandatory)][string]$PreviousBinary,
    [string]$Screenshots,
    [string]$PreviousSdkPython,
    [string]$Report
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$makensis = Join-Path $env:LOCALAPPDATA 'tauri/NSIS/makensis.exe'
$id = [Guid]::NewGuid().ToString('N')
$product = "LunimaUpgradeQA-$id"
$directory = Join-Path ([IO.Path]::GetTempPath()) $product
$destination = Join-Path $directory 'Custom Install'
$binary = Join-Path $destination 'lunima-desktop.exe'
$registration = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$product"
$remembered = "HKCU:\Software\LunimaUpgradeQA\$product"
$encoding = [Text.UTF8Encoding]::new($true)

function BuildFixture([string]$stage, [string]$source, [string]$payload) {
    $folder = Join-Path $directory $stage
    New-Item -ItemType Directory -Path $folder | Out-Null
    Get-ChildItem -LiteralPath $source -Filter '*.nsh' -File | Copy-Item -Destination $folder
    $script = [IO.File]::ReadAllText((Join-Path $source 'installer.nsi'))
    foreach ($include in Get-ChildItem -LiteralPath $folder -Filter '*.nsh' -File) {
        $script = $script -replace ('(?m)^(\s*)!include "[^"]*[\\/]' + [regex]::Escape($include.Name) + '"'), ('$1!include "' + $include.Name + '"')
    }
    # Isolate registry, shortcuts and package identity while exercising the rendered installer.
    $defines = @{ PRODUCTNAME = $product; MANUFACTURER = 'LunimaUpgradeQA'; BUNDLEID = "dev.lunima.upgradeqa.$id"; MAINBINARYSRCPATH = (Resolve-Path $payload).Path }
    foreach ($name in $defines.Keys) {
        $pattern = '(?m)^!define ' + $name + ' "[^"]*"'
        if (![regex]::IsMatch($script, $pattern)) { throw "Missing installer definition $name" }
        $script = [regex]::Replace($script, $pattern, "!define $name ""$($defines[$name])""")
    }
    # The driver launches the application itself with a private workspace and WebView profile.
    $script = $script.Replace('!define MUI_FINISHPAGE_RUN_FUNCTION', "!define MUI_FINISHPAGE_RUN_NOTCHECKED" + [Environment]::NewLine + '!define MUI_FINISHPAGE_RUN_FUNCTION')
    if ($stage -eq 'old') {
        $script = $script.Replace('Section Uninstall', ('Section Uninstall', '  FileOpen $0 "$INSTDIR\old-uninstaller-ran" w', '  FileClose $0' -join [Environment]::NewLine))
    } elseif ($Screenshots) {
        # Hold the actual progress page long enough to capture a fast local install.
        $script = $script.Replace('Section Install', ('Section Install', '  Sleep 1800' -join [Environment]::NewLine))
    }
    $sourceFile = Join-Path $folder 'installer.nsi'
    [IO.File]::WriteAllText($sourceFile, $script, $encoding)
    & $makensis /V1 $sourceFile | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Could not build $stage fixture." }
    return (Get-Item -LiteralPath (Join-Path $folder 'nsis-output.exe')).FullName
}

# Click only this test process's forward button, just as a user would when opening the setup EXE.
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class UpgradeWizard {
  delegate bool EnumProc(IntPtr hwnd, IntPtr arg);
  [DllImport("user32")] static extern bool EnumWindows(EnumProc callback, IntPtr arg);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
  [DllImport("user32")] static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
  [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr hwnd);
  [DllImport("user32")] static extern bool EnumChildWindows(IntPtr hwnd, EnumProc callback, IntPtr arg);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder text, int count);
  [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  [DllImport("user32")] public static extern bool RedrawWindow(IntPtr hwnd, IntPtr rect, IntPtr region, uint flags);
  [DllImport("user32")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int width, int height, uint flags);
  [DllImport("user32")] public static extern bool ShowWindow(IntPtr hwnd, int command);
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
  [DllImport("user32")] public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
  [DllImport("user32")] public static extern bool ClientToScreen(IntPtr hwnd, ref Point point);
  [DllImport("user32")] static extern IntPtr WindowFromPoint(Point point);
  [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr hwnd, uint flag);
  public static bool Owns(IntPtr window, int x, int y) {
    return GetAncestor(WindowFromPoint(new Point { X = x, Y = y }), 2) == window;
  }
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr SendMessageW(IntPtr hwnd, int message, IntPtr count, StringBuilder text);
  [DllImport("user32")] static extern bool PostMessage(IntPtr hwnd, int message, IntPtr w, IntPtr l);
  public static IntPtr Find(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((window, arg) => {
      uint owner; GetWindowThreadProcessId(window, out owner);
      if (owner != pid) return true;
      var type = new StringBuilder(32); GetClassName(window, type, 32);
      if (type.ToString() != "#32770" || GetDlgItem(window, 1) == IntPtr.Zero) return true;
      found = window; return false;
    }, IntPtr.Zero);
    return found;
  }
  public static IntPtr FindCloseRunningApp(int pid, string product) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((window, arg) => {
      uint owner; GetWindowThreadProcessId(window, out owner);
      if (owner != pid || GetDlgItem(window, 1) == IntPtr.Zero || GetDlgItem(window, 2) == IntPtr.Zero) return true;
      if (!Controls(window).Contains(product + " 正在运行") || !Controls(window).Contains("点击确定以终止运行")) return true;
      found = window; return false;
    }, IntPtr.Zero);
    return found;
  }
  static string Text(IntPtr handle) {
    var caption = new StringBuilder(256);
    SendMessageW(handle, 13, new IntPtr(256), caption);
    return caption.ToString().Replace("&", "");
  }
  public static string Controls(IntPtr window) {
    var result = new StringBuilder(Text(window));
    EnumChildWindows(window,(child,arg)=> { var s = Text(child); if (s.Length > 0) result.Append("|").Append(s); return true; },IntPtr.Zero);
    return result.ToString();
  }
  public static string Forward(IntPtr window) {
    var button = GetDlgItem(window, 1);
    return IsWindowEnabled(button) ? Text(button) : "";
  }
  public static void Next(IntPtr window) {
    PostMessage(GetDlgItem(window, 1), 0xF5, IntPtr.Zero, IntPtr.Zero); // BM_CLICK
  }
}
'@

function SaveWizard([IntPtr]$handle, [string]$name) {
    if (!$Screenshots) { return }
    [void][IO.Directory]::CreateDirectory($Screenshots)
    $dpi = [UpgradeWizard]::SetThreadDpiAwarenessContext([IntPtr](-4))
    # Capture only the fixture's client area, after checking it is unobscured.
    [void][UpgradeWizard]::ShowWindow($handle, 4)
    [void][UpgradeWizard]::SetWindowPos($handle, [IntPtr](-1), 40, 40, 0, 0, 0x51)
    [void][UpgradeWizard]::RedrawWindow($handle, [IntPtr]::Zero, [IntPtr]::Zero, 0x185)
    Start-Sleep -Milliseconds 400
    $rect = [UpgradeWizard+Rect]::new()
    $origin = [UpgradeWizard+Point]::new()
    [void][UpgradeWizard]::GetClientRect($handle, [ref]$rect)
    [void][UpgradeWizard]::ClientToScreen($handle, [ref]$origin)
    foreach ($x in @(5, [int]($rect.Right / 2), ($rect.Right - 5))) {
        foreach ($y in @(5, [int]($rect.Bottom / 2), ($rect.Bottom - 5))) {
            if (![UpgradeWizard]::Owns($handle, $origin.X + $x, $origin.Y + $y)) { throw 'The fixture is obscured.' }
        }
    }
    $image = [Drawing.Bitmap]::new($rect.Right, $rect.Bottom, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        $graphics.CopyFromScreen([int]$origin.X, [int]$origin.Y, 0, 0, $image.Size)
    } finally { $graphics.Dispose(); [void][UpgradeWizard]::SetWindowPos($handle, [IntPtr](-2), -6000, 0, 0, 0, 0x11) }
    try {
        $image.Save((Join-Path $Screenshots "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $colors = [Collections.Generic.HashSet[int]]::new()
        for ($y = 75; $y -lt $image.Height - 75; $y += 3) {
            for ($x = 20; $x -lt $image.Width - 20; $x += 3) { [void]$colors.Add($image.GetPixel($x, $y).ToArgb()) }
        }
        if ($colors.Count -lt 12) { throw "Installer preview did not paint: $name" }
    }
    finally { $image.Dispose(); [void][UpgradeWizard]::SetThreadDpiAwarenessContext($dpi) }
}

function CheckStartPage([string]$installer, [string]$title, [string]$name) {
    $preview = Start-Process -WindowStyle Hidden -FilePath $installer -ArgumentList '/NS' -PassThru
    try {
        $limit = [DateTime]::UtcNow.AddSeconds(12)
        do {
            Start-Sleep -Milliseconds 200
            $handle = [UpgradeWizard]::Find($preview.Id)
            $ready = $handle -ne [IntPtr]::Zero -and [UpgradeWizard]::Controls($handle).Contains($title)
        } until ($ready -or $preview.HasExited -or [DateTime]::UtcNow -gt $limit)
        if (!$ready) { throw "The expected installer page did not open: $title" }
        SaveWizard $handle $name
    } finally { if (!$preview.HasExited) { $preview.Kill(); $preview.WaitForExit() } }
}

New-Item -ItemType Directory -Path $directory | Out-Null
$release = Join-Path $repo 'target/release/lunima-desktop.exe'
$probe = Join-Path $PSScriptRoot 'upgrade-state.mjs'
try {
    $old = BuildFixture 'old' (Resolve-Path $PreviousSource).Path $PreviousBinary
    $new = BuildFixture 'new' (Join-Path $repo 'target/release/nsis/x64') $release
    CheckStartPage $new '安装 Lunima' 'installer-fresh'
    $first = Start-Process -WindowStyle Hidden -FilePath $old -ArgumentList "/S /NS /D=$destination" -PassThru -Wait
    if ($first.ExitCode -ne 0 -or !(Test-Path -LiteralPath $binary)) { throw 'The old version did not install.' }
    $previousVersion = (Get-ItemProperty -LiteralPath $registration).DisplayVersion
    if ($PreviousSdkPython) {
        & $PreviousSdkPython (Join-Path $PSScriptRoot 'upgrade-policy.py') (Join-Path $directory 'workspace')
        if ($LASTEXITCODE -ne 0) { throw 'The baseline wheel could not configure the approval policy.' }
        $env:LUNIMA_UPGRADE_RUNTIME = '1'
    }
    # The old executor intentionally outlives the seed process. Wait for node by
    # PID so redirected PowerShell output cannot keep the upgrade waiting for it.
    $seedProcess = Start-Process -WindowStyle Hidden -FilePath (Get-Command node).Source -ArgumentList @(
        ('"' + $probe + '"'), 'seed', ('"' + $binary + '"'), ('"' + $directory + '"')
    ) -RedirectStandardError (Join-Path $directory 'seed-error.txt') -PassThru
    if (!$seedProcess.WaitForExit(90000) -or $seedProcess.ExitCode -ne 0) { throw ("Could not create old-version data. " + (Get-Content (Join-Path $directory 'seed-error.txt') -Raw)) }
    $endpointFile = Join-Path $directory 'workspace/endpoint.json'
    $previousPid = (Get-Content -LiteralPath $endpointFile -Raw | ConvertFrom-Json).pid
    $candidate = Get-Process -Id $previousPid
    if ($candidate.Path -ne $binary) { throw 'The old executor did not belong to the isolated installation.' }
    $previousWorker = $candidate
    [void]$previousWorker.Handle
    $upgrade = Start-Process -WindowStyle Hidden -FilePath $new -ArgumentList '/NS' -PassThru
    $limit = [DateTime]::UtcNow.AddSeconds(50)
    $lastPage = ''
    $capturedProgress = $false
    $approvedClose = $false
    while (!$upgrade.HasExited -and [DateTime]::UtcNow -lt $limit) {
        $closePrompt = [UpgradeWizard]::FindCloseRunningApp($upgrade.Id, $product)
        if ($closePrompt -ne [IntPtr]::Zero) {
            if (!$approvedClose) { Write-Output 'Upgrade action: close the running fixture executor' }
            $approvedClose = $true
            [UpgradeWizard]::Next($closePrompt)
            Start-Sleep -Milliseconds 250
            continue
        }
        $handle = [UpgradeWizard]::Find($upgrade.Id)
        if ($handle -ne [IntPtr]::Zero) {
            $caption = [UpgradeWizard]::Forward($handle)
            if ($Screenshots -and !$capturedProgress -and [UpgradeWizard]::Controls($handle).Contains('正在写入应用文件')) {
                SaveWizard $handle 'installer-progress'
                $capturedProgress = $true
            }
            if ($caption -and $caption -ne $lastPage) {
                Write-Output "Upgrade action: $caption"
                $lastPage = $caption
            }
            if ($caption -match '更新|完成|下一步|^Next|^Install$|^Finish$|^Close$') {
                if ($caption -match '更新') { SaveWizard $handle 'installer-upgrade' }
                if ($caption -match '完成') { SaveWizard $handle 'installer-finish' }
                [UpgradeWizard]::Next($handle)
            }
        }
        Start-Sleep -Milliseconds 250
    }
    if (!$upgrade.HasExited) {
        $visible = if ($handle -ne [IntPtr]::Zero) { [UpgradeWizard]::Controls($handle) } else { 'no installer dialog' }
        $upgrade.Kill()
        throw "Interactive upgrade stalled: $visible"
    }
    if ($upgrade.ExitCode -ne 0 -or (Test-Path -LiteralPath (Join-Path $destination 'old-uninstaller-ran'))) { throw 'The upgrade ran the old uninstaller or failed.' }
    if (!$previousWorker.WaitForExit(5000)) { throw 'The old executor survived the in-place upgrade.' }
    if ($Screenshots -and !$capturedProgress) { throw 'The interactive progress page was not observed.' }
    $installed = Get-ItemProperty -LiteralPath $registration
    if ($installed.InstallLocation.Trim('"') -ne $destination -or [version]$installed.DisplayVersion -le [version]$previousVersion) { throw 'The version or install directory did not carry forward.' }
    if ((Get-FileHash -LiteralPath $binary).Hash -ne (Get-FileHash -LiteralPath $release).Hash) { throw 'The executable was not updated.' }
    & node $probe verify $binary $directory $previousPid
    if ($LASTEXITCODE -ne 0) { throw 'The upgraded application did not restore the previous data.' }
    CheckStartPage $new '修复 Lunima' 'installer-repair'
    if ($PreviousSdkPython -and $Report) {
        $result = Get-Content (Join-Path $directory 'runtime-after.json') -Raw | ConvertFrom-Json
        $result | Add-Member -NotePropertyName previous_version -NotePropertyValue $previousVersion
        $result | Add-Member -NotePropertyName candidate_version -NotePropertyValue $installed.DisplayVersion
        $result | Add-Member -NotePropertyName installed_file_version -NotePropertyValue (Get-Item -LiteralPath $binary).VersionInfo.FileVersion
        $result | Add-Member -NotePropertyName installed_binary_sha256 -NotePropertyValue (Get-FileHash -LiteralPath $binary).Hash.ToLowerInvariant()
        $installer = Join-Path $repo ("target/release/bundle/nsis/Lunima_" + $installed.DisplayVersion + "_x64-setup.exe")
        $result | Add-Member -NotePropertyName installer_sha256 -NotePropertyValue (Get-FileHash -LiteralPath $installer).Hash.ToLowerInvariant()
        $result | Add-Member -NotePropertyName old_uninstaller_calls -NotePropertyValue 0
        $result | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $Report -Encoding utf8
    }
    Write-Output "$previousVersion -> $($installed.DisplayVersion): in-place upgrade replaced the running executor and preserved the draft, selected chat, theme, model profile, QQ configuration and Gmail client."
} finally {
    if ($PreviousSdkPython) { Remove-Item Env:LUNIMA_UPGRADE_RUNTIME -ErrorAction SilentlyContinue }
    if ($upgrade -and !$upgrade.HasExited) { $upgrade.Kill(); $upgrade.WaitForExit() }
    if ($previousWorker -and !$previousWorker.HasExited) { $previousWorker.Kill(); $previousWorker.WaitForExit() }
    $uninstaller = Join-Path $destination 'uninstall.exe'
    if ((Test-Path -LiteralPath $uninstaller) -and (Resolve-Path -LiteralPath $uninstaller).Path -eq [IO.Path]::Combine($directory, 'Custom Install', 'uninstall.exe')) {
        Start-Process -WindowStyle Hidden -FilePath $uninstaller -ArgumentList "/S _?=$destination" -Wait
    }
    if ((Test-Path -LiteralPath $remembered) -and $product -match '^LunimaUpgradeQA-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $remembered
    }
    if ($product -match '^LunimaUpgradeQA-[0-9a-f]{32}$' -and (Resolve-Path -LiteralPath $directory).Path -eq [IO.Path]::Combine([IO.Path]::GetTempPath(), $product)) {
        # WebView2 can release the synthetic profile after the test window has exited.
        for ($attempt = 0; $attempt -lt 20; $attempt++) {
            try {
                Remove-Item -LiteralPath $directory -Recurse -Force -ErrorAction Stop
                break
            } catch {
                if ($attempt -eq 19) { Write-Warning "Temporary WebView profile still in use: $directory" }
                Start-Sleep -Milliseconds 250
            }
        }
    }
}
