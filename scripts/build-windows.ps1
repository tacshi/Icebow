$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Out = Join-Path $Root 'build'
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }

function Stop-Build([string]$Why) {
    [Console]::Error.WriteLine("Error: $Why")
    exit 1
}
trap { Stop-Build "$_" }

$Help = @'
Builds Icebow for this PC, with a PC's icon (src/presence/app_icon/glacier-windows.png, rounded out to its
edges: nsh.json's is square, for a phone's system to round).

  scripts\build-windows.ps1 debug     build\Icebow-<arch>-debug\Icebow.exe, fast unoptimized dev build
  scripts\build-windows.ps1 release   build\Icebow-<version>-windows-<arch>-setup.exe, and the
                                      same programs as a .zip, for nsh's updater

debug builds unoptimized Icebow.exe and icebowd.exe with Cargo (fast incremental dev rebuilds,
staging fonts and icon beside them without running `nsh package`). release builds optimized
programs with `nsh package` and `cargo build --release`, then packages the .zip and installer.
Each carries its host, icebowd.exe, beside its own program: the app starts it from there whenever
it finds none. A debug app that is running is closed while it is replaced, and so is a host that
runs from it; each starts again from the new build. A terminal or session of that host ends with
it, so a build run there (from a phone, say) hands this last step to `scripts\build-windows.ps1 replace`,
started apart from the host, and Icebow comes back a few seconds later. What that step did is kept
in build\logs\windows-replace.log. The installer takes Inno Setup 6
(https://jrsoftware.org/isinfo.php); without it a release is only the .zip.

Signing: ICEBOW_WIN_SIGN_CERT names a code signing certificate, by its thumbprint in the
certificate store or as a .pfx file (its password in ICEBOW_WIN_SIGN_PASSWORD), and signtool
from the Windows SDK signs the programs and the installer with it. Unset, nothing is signed,
and SmartScreen warns about a release on other PCs. A release's signatures are timestamped by
ICEBOW_WIN_TIMESTAMP (default http://timestamp.digicert.com) and must be trusted on this PC.

Runs in Windows PowerShell 5.1 and PowerShell 7.
'@

$Mode = if ($args.Count -gt 0) { "$($args[0])" } else { '' }
if ($Mode -in '-h', '--help', '/?') {
    $Help
    exit 0
}
if ($Mode -notin 'debug', 'release', 'replace' -or $args.Count -gt 1) {
    Stop-Build 'usage: scripts\build-windows.ps1 debug|release (see --help)'
}
if ([Environment]::OSVersion.Platform -ne 'Win32NT') { Stop-Build 'a Windows build runs on Windows.' }
$NeededTools = if ($Mode -eq 'release') { @('nsh', 'cargo', 'rustc', 'git') } else { @('cargo', 'rustc') }
foreach ($needed in $NeededTools) {
    if (-not (Get-Command $needed -ErrorAction SilentlyContinue)) {
        Stop-Build "the $needed command is needed. nsh: https://nsh.dev; Cargo and rustc: https://rustup.rs; git: https://git-scm.com"
    }
}

$App = Get-Content -Raw -LiteralPath (Join-Path $Root 'nsh.json') | ConvertFrom-Json
$Name = $App.name
$Version = $App.version
$Triple = (& rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
$Arch = switch -Wildcard ($Triple) {
    'x86_64-*' { 'x64' }
    'aarch64-*' { 'arm64' }
    default { $Triple }
}
$Package = Join-Path $Out 'nsh\windows'
$Built = Join-Path $Package $Name
$DebugApp = Join-Path $Out "$Name-$Arch-debug"
$ReplaceLog = Join-Path $Out 'logs\windows-replace.log'
$Replacing = 'Putting the new build in place'

function Stop-Running([string]$Program, [string]$What) {
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Program })
    if ($running.Count -eq 0) { return $false }
    Write-Host "Closing $What"
    foreach ($process in $running) {
        if ($process.CloseMainWindow() -and $process.WaitForExit(5000)) { continue }
        try { $process.Kill(); $process.WaitForExit() } catch { if (-not $process.HasExited) { throw } }
    }
    $true
}

function Test-RunsUnder([string]$Program) {
    $all = @{}
    foreach ($process in Get-CimInstance Win32_Process) { $all[[int]$process.ProcessId] = $process }
    $at = $all[$PID]
    while ($at) {
        if ($at.ExecutablePath -eq $Program) { return $true }
        $up = $all[[int]$at.ParentProcessId]
        if (-not $up -or $up.ProcessId -eq $at.ProcessId -or $up.CreationDate -gt $at.CreationDate) { return $false }
        $at = $up
    }
    $false
}

function Set-DebugApp {
    if (-not (Test-Path -LiteralPath (Join-Path $Built "$Name.exe") -PathType Leaf)) { Stop-Build "there is no build in $Built to put in place" }
    $app = Join-Path $DebugApp "$Name.exe"
    $daemon = Join-Path $DebugApp 'icebowd.exe'
    $tsnet = Join-Path $DebugApp 'icebow-tsnet.exe'
    $wasOpen = Stop-Running $app 'the debug app, which is running'
    $hostRan = Stop-Running $daemon 'the host that runs from the debug app'
    $null = Stop-Running $tsnet 'the built-in Tailscale helper'
    try {
        if (Test-Path -LiteralPath $DebugApp) { Remove-Item -LiteralPath $DebugApp -Recurse -Force }
        Move-Item -LiteralPath $Built -Destination $DebugApp
        Write-Host "Built $app"
    } finally {
        $hostFailed = $false
        if ($hostRan -and (Test-Path -LiteralPath $daemon -PathType Leaf)) {
            $prevPref = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                & $daemon start
                $hostFailed = $LASTEXITCODE -ne 0
            } finally {
                $ErrorActionPreference = $prevPref
            }
        }
        if ($wasOpen -and (Test-Path -LiteralPath $app -PathType Leaf)) {
            Write-Host 'Opening the debug app again'
            Start-Process -FilePath $app -WorkingDirectory $DebugApp
        }
        if ($hostFailed) { Stop-Build 'its host did not start again' }
    }
}

# A host's terminals are in a job that ends with the host, so the step that closes it is started by
# WMI, outside that job. Through cmd, as a PowerShell that WMI starts itself runs nothing; and in pwsh
# when there is one, as Windows PowerShell started under WMI can be refused ("Access is denied").
function Start-Replace {
    $shell = (Get-Command pwsh.exe -ErrorAction SilentlyContinue).Source
    if (-not $shell) { $shell = (Get-Process -Id $PID).Path }
    $line = "cmd.exe /d /s /c `"`"$shell`" -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" replace > `"$ReplaceLog`" 2>&1`""
    $hidden = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }
    Write-Host 'Next a process of its own closes the old host, and this terminal or session with it, puts the new build'
    Write-Host "in place and starts Icebow again, in a few seconds. Its log: $ReplaceLog"
    if (Test-Path -LiteralPath $ReplaceLog) { Remove-Item -LiteralPath $ReplaceLog -Force }
    $started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
        CommandLine = $line; CurrentDirectory = $Root; ProcessStartupInformation = $hidden
    }
    if ($started.ReturnValue -ne 0) { Stop-Build "Windows would not start that step (error $($started.ReturnValue)). The build is in $Built" }
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        if (@(Get-Content -LiteralPath $ReplaceLog -ErrorAction SilentlyContinue) -contains $Replacing) { return }
        if (-not (Get-Process -Id $started.ProcessId -ErrorAction SilentlyContinue)) { break }
        Start-Sleep -Milliseconds 200
    }
    $said = @(Get-Content -LiteralPath $ReplaceLog -ErrorAction SilentlyContinue) -join ' '
    Stop-Build "that step did not start ($said). The build is in $Built"
}

if ($Mode -eq 'replace') {
    Write-Host $Replacing
    Start-Sleep -Seconds 2 # so what the build said last reaches the device showing its terminal, before that ends
    Set-DebugApp
    exit 0
}

if ($Mode -eq 'release') {
    $Locked = Select-String -LiteralPath (Join-Path $Root 'Cargo.lock') -Pattern '^name = "nsh-core"$' -Context 0, 1
    $Wanted = if ($Locked) { $Locked.Context.PostContext[0] -replace '^version = "(.+)"$', '$1' }
    $Have = ("$(& nsh --version)" -split ' ')[1]
    if ($Wanted -and $Have -ne $Wanted) {
        Stop-Build ("nsh $Have is installed, and Icebow is built on nsh $Wanted. Install that one, then build again:`n" +
            "  `$env:NSH_VERSION = 'v$Wanted'; irm https://nsh.dev/install.ps1 | iex")
    }
}

$Log = Join-Path $Out "logs\windows-$Mode.log"
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Log) | Out-Null
[IO.File]::WriteAllText($Log, '')

function Invoke-Logged([string]$Program, [string[]]$Arguments) {
    $previous = $ErrorActionPreference
    $encoding = [Console]::OutputEncoding
    $ErrorActionPreference = 'Continue'
    try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch { }
    try {
        & $Program @Arguments 2>&1 | ForEach-Object { "$_" } | Out-File -LiteralPath $Log -Append -Encoding utf8
        $status = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
        try { [Console]::OutputEncoding = $encoding } catch { }
    }
    if ($status -ne 0) {
        Get-Content -LiteralPath $Log -Tail 100 | ForEach-Object { [Console]::Error.WriteLine($_) }
        Stop-Build "$(Split-Path -Leaf $Program) failed (full log: $Log)"
    }
}

function Remove-StaleBuilds {
    $sep = [string][char]0x1f
    $removed = $false
    $infos = Get-ChildItem -Path "$Target\*\nsh-app-*.d", "$Target\*\*\nsh-app-*.d" -File -ErrorAction SilentlyContinue
    foreach ($info in $infos) {
        $line = "$(Get-Content -LiteralPath $info.FullName -TotalCount 1)".Replace('\ ', $sep)
        $at = $line.IndexOf(': ')
        if ($at -lt 0) { continue }
        $output = $line.Substring(0, $at).Replace($sep, ' ')
        if (-not (Test-Path -LiteralPath $output -PathType Leaf)) { continue }
        $built = (Get-Item -LiteralPath $output).LastWriteTimeUtc
        $sources = @('Cargo.lock', 'Cargo.toml', 'nsh.json' | ForEach-Object { Join-Path $Root $_ }) +
            @($line.Substring($at + 2).Split(' ') | Where-Object { $_ } | ForEach-Object { $_.Replace($sep, ' ') })
        foreach ($source in $sources) {
            if ((Test-Path -LiteralPath $source -PathType Leaf) -and (Get-Item -LiteralPath $source).LastWriteTimeUtc -gt $built) {
                Remove-Item -LiteralPath $output -Force
                $removed = $true
                break
            }
        }
    }
    if ($removed) { Write-Host 'Rebuilding the app: its code changed since it was built' }
}

function Get-ProgramFolders {
    @(${env:ProgramFiles(x86)}, $env:ProgramFiles) | Where-Object { $_ } | Select-Object -Unique
}

function Find-SignTool {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $processor = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    $kind = if ($processor -eq 'ARM64') { 'arm64' } else { 'x64' }
    $kits = Get-ProgramFolders | ForEach-Object { Join-Path $_ 'Windows Kits\10\bin' }
    $kits | ForEach-Object { Get-ChildItem -Path "$_\*\$kind\signtool.exe", "$_\$kind\signtool.exe" -ErrorAction SilentlyContinue } |
        Sort-Object { try { [version]$_.Directory.Parent.Name } catch { [version]'0.0' } } -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}

function Find-InnoSetup {
    $onPath = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $installed = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1' |
        ForEach-Object { (Get-ItemProperty -LiteralPath $_ -ErrorAction SilentlyContinue).InstallLocation }
    @($installed) + @(Get-ProgramFolders | ForEach-Object { Join-Path $_ 'Inno Setup 6' }) |
        Where-Object { $_ } | ForEach-Object { Join-Path $_ 'ISCC.exe' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}

$Certificate = $env:ICEBOW_WIN_SIGN_CERT
$PfxPath = $null
if ($Certificate) {
    $SignTool = Find-SignTool
    if (-not $SignTool) { Stop-Build 'signing takes signtool, from the Windows SDK: https://developer.microsoft.com/windows/downloads/windows-sdk' }
    $Signing = @('sign', '/fd', 'SHA256')
    if (Test-Path -LiteralPath $Certificate -PathType Leaf) {
        $PfxPath = (Resolve-Path -LiteralPath $Certificate).Path
    } else {
        $Signing += '/sha1', ($Certificate -replace '\s', '')
    }
    if ($Mode -eq 'release') {
        $Timestamp = if ($env:ICEBOW_WIN_TIMESTAMP) { $env:ICEBOW_WIN_TIMESTAMP } else { 'http://timestamp.digicert.com' }
        $Signing += '/tr', $Timestamp, '/td', 'SHA256'
    }
}

function Add-Signatures([string[]]$Files) {
    $importedCertPath = $null
    try {
        $signArgs = $Signing
        if ($PfxPath) {
            if ($env:ICEBOW_WIN_SIGN_PASSWORD) {
                $securePw = ConvertTo-SecureString -String $env:ICEBOW_WIN_SIGN_PASSWORD -AsPlainText -Force
                $pfxCert = (Get-PfxData -FilePath $PfxPath -Password $securePw).EndEntityCertificates | Select-Object -First 1
                if (-not $pfxCert -or -not $pfxCert.Thumbprint) {
                    Stop-Build "could not read a signing certificate thumbprint from $PfxPath"
                }
                $thumbprint = $pfxCert.Thumbprint
                $existingPath = "Cert:\CurrentUser\My\$thumbprint"
                if (-not (Test-Path -LiteralPath $existingPath)) {
                    $certObj = Import-PfxCertificate -FilePath $PfxPath -CertStoreLocation 'Cert:\CurrentUser\My' -Password $securePw
                    $thumbprint = $certObj.Thumbprint
                    $importedCertPath = "Cert:\CurrentUser\My\$thumbprint"
                }
                $signArgs += '/sha1', $thumbprint
            } else {
                $signArgs += '/f', $PfxPath
            }
        }
        Invoke-Logged $SignTool ($signArgs + $Files)
        if ($Mode -eq 'release') { Invoke-Logged $SignTool (@('verify', '/pa') + $Files) }
    } finally {
        if ($importedCertPath -and (Test-Path -LiteralPath $importedCertPath)) {
            try {
                Remove-Item -LiteralPath $importedCertPath -DeleteKey -Force -ErrorAction Stop
            } catch {
                Remove-Item -LiteralPath $importedCertPath -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

function Write-WindowsIcon([string]$PngPath, [string]$IcoPath) {
    if ((Test-Path -LiteralPath $IcoPath -PathType Leaf) -and
        (Get-Item -LiteralPath $IcoPath).LastWriteTimeUtc -ge (Get-Item -LiteralPath $PngPath).LastWriteTimeUtc) {
        return
    }
    $script = @'
param([string]$src, [string]$dst)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$sizes = @(16, 32, 48, 256)
$orig = [System.Drawing.Image]::FromFile($src)
try {
    $frames = foreach ($size in $sizes) {
        $bmp = New-Object System.Drawing.Bitmap($size, $size)
        try {
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            try {
                $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
                $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
                $g.DrawImage($orig, 0, 0, $size, $size)
            } finally { $g.Dispose() }
            $ms = New-Object System.IO.MemoryStream
            try {
                $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
                [PSCustomObject]@{ Size = $size; Bytes = $ms.ToArray() }
            } finally { $ms.Dispose() }
        } finally { $bmp.Dispose() }
    }
} finally { $orig.Dispose() }
$dir = Split-Path -Parent $dst
if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
$out = [System.IO.File]::Create($dst)
try {
    $bw = New-Object System.IO.BinaryWriter($out)
    try {
        $bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$frames.Count)
        $offset = 6 + 16 * $frames.Count
        foreach ($f in $frames) {
            $dim = if ($f.Size -ge 256) { [byte]0 } else { [byte]$f.Size }
            $bw.Write($dim); $bw.Write($dim); $bw.Write([byte]0); $bw.Write([byte]0)
            $bw.Write([uint16]1); $bw.Write([uint16]32)
            $bw.Write([uint32]$f.Bytes.Length); $bw.Write([uint32]$offset)
            $offset += $f.Bytes.Length
        }
        foreach ($f in $frames) { $bw.Write($f.Bytes) }
    } finally { $bw.Dispose() }
} finally { $out.Dispose() }
'@
    if ($PSVersionTable.PSEdition -ne 'Core') {
        & ([scriptblock]::Create($script)) $PngPath $IcoPath
        return
    }
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("& { $script } '$($PngPath -replace "'", "''")' '$($IcoPath -replace "'", "''")'"))
    Invoke-Logged 'powershell.exe' @('-NoProfile', '-NonInteractive', '-EncodedCommand', $encoded)
}

function Write-Utf8IfChanged([string]$Path, [string]$Content) {
    if ((Test-Path -LiteralPath $Path -PathType Leaf) -and ([IO.File]::ReadAllText($Path) -eq $Content)) {
        return
    }
    [IO.File]::WriteAllText($Path, $Content, (New-Object Text.UTF8Encoding($false)))
}

# nsh 0.10.x rejects apps whose direct nsh-* dependencies are redirected by
# [patch.crates-io] to paths outside a full longbridge/nsh checkout. Stage a
# thin wrapper package inside build\nsh-package (which still inherits
# $Root\.cargo\config.toml so all local patches apply when Cargo compiles)
# whose only direct nsh-* dependencies come from crates.io.
function Initialize-NshPackageStage([string]$Stage) {
    New-Item -ItemType Directory -Force -Path $Stage | Out-Null

    $nshVersion = $null
    $lockPath = Join-Path $Root 'Cargo.lock'
    if (Test-Path -LiteralPath $lockPath -PathType Leaf) {
        $lockMatch = Select-String -LiteralPath $lockPath -Pattern '^name = "nsh-core"$' -Context 0, 1 | Select-Object -First 1
        if ($lockMatch -and $lockMatch.Context.PostContext.Count -gt 0 -and $lockMatch.Context.PostContext[0] -match '^version = "([^"]+)"$') {
            $nshVersion = $Matches[1]
        }
    }
    if (-not $nshVersion) {
        $tomlText = Get-Content -Raw -LiteralPath (Join-Path $Root 'Cargo.toml')
        if ($tomlText -match '(?m)^\s*nsh-core\s*=\s*\{[^}]*version\s*=\s*"([^"]+)"') {
            $nshVersion = $Matches[1]
        } elseif ($tomlText -match '(?m)^\s*nsh-core\s*=\s*"([^"]+)"') {
            $nshVersion = $Matches[1]
        }
    }
    if (-not $nshVersion) { Stop-Build 'could not determine nsh-core version from Cargo.lock or Cargo.toml' }

    $patched = @{}
    $cfgPath = Join-Path $Root '.cargo\config.toml'
    if (Test-Path -LiteralPath $cfgPath -PathType Leaf) {
        $inPatch = $false
        foreach ($raw in (Get-Content -LiteralPath $cfgPath)) {
            $line = $raw.Trim()
            if (-not $line -or $line.StartsWith('#')) { continue }
            if ($line.StartsWith('[')) { $inPatch = $line.StartsWith('[patch.'); continue }
            if ($inPatch -and $line.Contains('=')) {
                $key = ($line -split '=', 2)[0].Trim().Trim('"').Trim("'")
                if ($key) { $patched[$key] = $true }
            }
        }
    }

    function Convert-StagePath($Value) {
        if ($Value -is [string]) {
            if (-not $Value -or [IO.Path]::IsPathRooted($Value)) { return $Value }
            return "../../$($Value -replace '\\', '/')"
        }
        if ($Value -is [PSCustomObject]) {
            $copy = [ordered]@{}
            foreach ($prop in $Value.PSObject.Properties) {
                $copy[$prop.Name] = Convert-StagePath $prop.Value
            }
            return [PSCustomObject]$copy
        }
        return $Value
    }

    $manifest = Get-Content -Raw -LiteralPath (Join-Path $Root 'nsh.json') | ConvertFrom-Json
    $appVersion = if ($manifest.version) { "$($manifest.version)" } else { '0.1.0' }
    $manifest.rust = '.'
    if ($manifest.PSObject.Properties['icon']) { $manifest.icon = Convert-StagePath $manifest.icon }
    if ($manifest.PSObject.Properties['theme']) { $manifest.theme = Convert-StagePath $manifest.theme }
    Write-Utf8IfChanged (Join-Path $Stage 'nsh.json') (($manifest | ConvertTo-Json -Depth 16) + "`n")

    $cargoLines = @(
        '[workspace]',
        '',
        '[package]',
        'name = "icebow-package"',
        "version = `"$appVersion`"",
        'edition = "2024"',
        'publish = false',
        '',
        '[lib]',
        'path = "lib.rs"',
        '',
        '[dependencies]',
        'icebow = { path = "../.." }',
        "nsh-core = `"$nshVersion`""
    )
    foreach ($entry in @(
        @('linux', 'nsh-platform-linux'),
        @('macos', 'nsh-platform-macos'),
        @('windows', 'nsh-platform-windows')
    )) {
        if (-not $patched.ContainsKey($entry[1])) {
            $cargoLines += @(
                '',
                "[target.'cfg(target_os = `"$($entry[0])`")'.dependencies]",
                "$($entry[1]) = { version = `"$nshVersion`", default-features = false }"
            )
        }
    }
    Write-Utf8IfChanged (Join-Path $Stage 'Cargo.toml') (($cargoLines -join "`n") + "`n")

    $libLines = @(
        'use nsh_core::prelude::*;',
        '',
        'pub use icebow::App;',
        '',
        '#[native_module("icebow/package")]',
        'fn native(_registry: &mut Registry) {}'
    )
    Write-Utf8IfChanged (Join-Path $Stage 'lib.rs') (($libLines -join "`n") + "`n")

    $stageLock = Join-Path $Stage 'Cargo.lock'
    if (Test-Path -LiteralPath $lockPath -PathType Leaf) {
        if (-not (Test-Path -LiteralPath $stageLock -PathType Leaf) -or
            (Get-Item -LiteralPath $lockPath).LastWriteTimeUtc -gt (Get-Item -LiteralPath $stageLock).LastWriteTimeUtc) {
            Copy-Item -LiteralPath $lockPath -Destination $stageLock -Force
        }
    }
}

Write-Host "Building $Name $Version for Windows ($Arch, $Mode)"
if (Test-Path -LiteralPath $Package) { Remove-Item -LiteralPath $Package -Recurse -Force }
Push-Location $Root
try {
    if ($Mode -eq 'debug') {
        Invoke-Logged 'cargo' @('build', '-p', 'icebow', '-p', 'icebowd', '--bin', $Name, '--bin', 'icebowd')
        New-Item -ItemType Directory -Force -Path $Built | Out-Null
        $DebugTarget = Join-Path $Target 'debug'
        Copy-Item -LiteralPath (Join-Path $DebugTarget "$Name.exe") -Destination $Built
        Copy-Item -LiteralPath (Join-Path $DebugTarget 'icebowd.exe') -Destination $Built
        $AssetsSource = Join-Path $Root 'assets'
        if (Test-Path -LiteralPath $AssetsSource -PathType Container) {
            $AssetsDest = Join-Path $Built 'nsh\assets\@icebow'
            New-Item -ItemType Directory -Force -Path $AssetsDest | Out-Null
            Copy-Item -Path (Join-Path $AssetsSource '*') -Destination $AssetsDest -Recurse -Force
        }
        $IconPng = Join-Path $Root 'src\presence\app_icon\glacier-windows.png'
        if (Test-Path -LiteralPath $IconPng -PathType Leaf) {
            $IconCache = Join-Path $Out 'windows-icon.ico'
            Write-WindowsIcon $IconPng $IconCache
            $NshDir = Join-Path $Built 'nsh'
            New-Item -ItemType Directory -Force -Path $NshDir | Out-Null
            Copy-Item -LiteralPath $IconCache -Destination (Join-Path $NshDir 'icon.ico')
        }
    } else {
        Remove-StaleBuilds
        # A release keeps the line tables of its programs beside them, so a backtrace in a person's
        # app.log can be read (scripts/read-backtrace.sh).
        $env:CARGO_PROFILE_RELEASE_DEBUG = 'line-tables-only'
        $env:CARGO_PROFILE_RELEASE_STRIP = 'none'
        # Use parallel ThinLTO across all CPU cores instead of single-threaded fat LTO in nsh's runner profile.
        if (-not $env:CARGO_PROFILE_RUNNER_LTO) { $env:CARGO_PROFILE_RUNNER_LTO = 'thin' }
        if (-not $env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS) { $env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS = '16' }
        $Stage = Join-Path $Out 'nsh-package'
        Initialize-NshPackageStage $Stage
        $prevTargetDir = $env:CARGO_TARGET_DIR
        $env:CARGO_TARGET_DIR = $Target
        try {
            Invoke-Logged 'nsh' @('package', '--target', 'windows', '--out', $Package, '--icon', (Join-Path $Root 'src\presence\app_icon\glacier-windows.png'), $Stage)
        } finally {
            if ($null -eq $prevTargetDir) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue } else { $env:CARGO_TARGET_DIR = $prevTargetDir }
        }
        Write-Host 'Building its host, icebowd'
        Invoke-Logged 'cargo' @('build', '--release', '-p', 'icebowd')
        if (-not (Test-Path -LiteralPath (Join-Path $Built "$Name.exe") -PathType Leaf)) { Stop-Build "nsh package made no $Built\$Name.exe" }
        Copy-Item -LiteralPath (Join-Path $Target 'release\icebowd.exe') -Destination $Built
        Copy-Item -LiteralPath (Join-Path $Root 'LICENSE'), (Join-Path $Root 'THIRD-PARTY-NOTICES.txt') -Destination $Built
    }
    $TsnetDir = Join-Path $Root 'tailscale-bridge'
    $TsnetExe = Join-Path $Built 'icebow-tsnet.exe'
    if (Test-Path -LiteralPath $TsnetDir -PathType Container) {
        $GoArch = if ($Arch -eq 'arm64') { 'arm64' } else { 'amd64' }
        $TsnetCacheDir = Join-Path $Out "tsnet\windows-$GoArch-$Mode"
        $TsnetCache = Join-Path $TsnetCacheDir 'icebow-tsnet.exe'
        if (Get-Command go -ErrorAction SilentlyContinue) {
            $tsnetFresh = $false
            if (($Mode -eq 'debug') -and (Test-Path -LiteralPath $TsnetCache -PathType Leaf)) {
                $cacheTime = (Get-Item -LiteralPath $TsnetCache).LastWriteTimeUtc
                $newer = $null
                if ((Get-Item -LiteralPath $PSCommandPath).LastWriteTimeUtc -gt $cacheTime) {
                    $newer = $PSCommandPath
                } else {
                    $newer = Get-ChildItem -LiteralPath $TsnetDir -Recurse -File -Include '*.go', '*.c', '*.h', 'go.mod', 'go.sum' |
                        Where-Object { $_.LastWriteTimeUtc -gt $cacheTime } | Select-Object -First 1
                }
                $tsnetFresh = ($null -eq $newer)
            }
            if (-not $tsnetFresh) {
                Write-Host "Building built-in Tailscale helper, icebow-tsnet.exe ($GoArch)"
                New-Item -ItemType Directory -Force -Path $TsnetCacheDir | Out-Null
                $tsnetTmp = "$TsnetCache.$PID.tmp"
                if (Test-Path -LiteralPath $tsnetTmp) { Remove-Item -LiteralPath $tsnetTmp -Force }
                $prevCgo = $env:CGO_ENABLED
                $prevGoos = $env:GOOS
                $prevGoarch = $env:GOARCH
                Push-Location $TsnetDir
                try {
                    $env:CGO_ENABLED = '0'
                    $env:GOOS = 'windows'
                    $env:GOARCH = $GoArch
                    $goArgs = if ($Mode -eq 'debug') {
                        @('build', '-o', $tsnetTmp, './cmd/icebow-tsnet')
                    } else {
                        @('build', '-trimpath', '-ldflags=-s -w', '-o', $tsnetTmp, './cmd/icebow-tsnet')
                    }
                    Invoke-Logged 'go' $goArgs
                    Move-Item -LiteralPath $tsnetTmp -Destination $TsnetCache -Force
                } finally {
                    Pop-Location
                    if (Test-Path -LiteralPath $tsnetTmp) { Remove-Item -LiteralPath $tsnetTmp -Force -ErrorAction SilentlyContinue }
                    if ($null -eq $prevCgo) { Remove-Item Env:CGO_ENABLED -ErrorAction SilentlyContinue } else { $env:CGO_ENABLED = $prevCgo }
                    if ($null -eq $prevGoos) { Remove-Item Env:GOOS -ErrorAction SilentlyContinue } else { $env:GOOS = $prevGoos }
                    if ($null -eq $prevGoarch) { Remove-Item Env:GOARCH -ErrorAction SilentlyContinue } else { $env:GOARCH = $prevGoarch }
                }
            }
            Copy-Item -LiteralPath $TsnetCache -Destination $TsnetExe -Force
        } elseif ($Mode -eq 'release') {
            Stop-Build 'go is required for Windows release builds so built-in Tailscale (icebow-tsnet.exe) is bundled.'
        } elseif (Test-Path -LiteralPath $TsnetCache -PathType Leaf) {
            Copy-Item -LiteralPath $TsnetCache -Destination $TsnetExe -Force
        } else {
            Write-Warning 'go not found; bundling debug build without built-in Tailscale helper (icebow-tsnet.exe).'
        }
    }

    # Icebow for a browser, which icebowd serves. scripts/build-web.sh builds it, in Git Bash or on
    # another computer, whose build/web folder can be copied here.
    $Site = Join-Path $Out "web\$Name"
    if ($Mode -eq 'release') {
        # Git for Windows brings a bash, beside the Git that says what the source is: three folders up
        # from where its programs are, or where its installer puts it. The bash on PATH may be the one
        # of Windows itself, which runs in Linux and sees another Git there, if any.
        $BesideGit = Join-Path "$(& git --exec-path)" '..\..\..\bin\bash.exe'
        $Installed = if ($env:ProgramFiles) { Join-Path $env:ProgramFiles 'Git\bin\bash.exe' }
        $Bash = @($BesideGit, $Installed) |
            Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } |
            Select-Object -First 1
        if (-not $Bash) {
            Stop-Build 'Git for Windows is needed, to tell whether Icebow for browsers is of this source.'
        }
        $Source = & $Bash 'scripts/web-sources.sh'
        if ($LASTEXITCODE -ne 0) { Stop-Build 'scripts/web-sources.sh could not tell what Icebow for browsers is made from.' }
        $MadeFrom = Join-Path $Out 'web\made-from'
        # A file with nothing in it reads as nothing at all, which has no text to trim.
        $Made = if (Test-Path -LiteralPath $MadeFrom -PathType Leaf) { "$(Get-Content -LiteralPath $MadeFrom -Raw)".Trim() }
        if ($Made -ne "$Source".Trim() -or -not (Test-Path -LiteralPath (Join-Path $Site 'index.html') -PathType Leaf)) {
            Stop-Build "Icebow for browsers in $Site is missing, or made from other source. Build it with scripts/build-web.sh."
        }
    }
    if (Test-Path -LiteralPath (Join-Path $Site 'index.html') -PathType Leaf) {
        $SiteHere = Join-Path $Built 'icebow-web'
        if (Test-Path -LiteralPath $SiteHere) { Remove-Item -LiteralPath $SiteHere -Recurse -Force }
        Copy-Item -LiteralPath $Site -Destination $SiteHere -Recurse
    } else {
        Write-Warning 'This debug build has no Icebow for browsers: scripts/build-web.sh makes it.'
    }
} finally {
    Pop-Location
}
if (-not (Test-Path -LiteralPath (Join-Path $Built "$Name.exe") -PathType Leaf)) { Stop-Build "build made no $Built\$Name.exe" }

if ($Certificate) {
    Write-Host "Signing with $(Split-Path -Leaf $Certificate)"
    $toSign = @("$Name.exe", 'icebowd.exe' | ForEach-Object { Join-Path $Built $_ })
    if (Test-Path -LiteralPath (Join-Path $Built 'icebow-tsnet.exe') -PathType Leaf) {
        $toSign += (Join-Path $Built 'icebow-tsnet.exe')
    }
    Add-Signatures $toSign
} elseif ($Mode -eq 'release') {
    Write-Host 'Not signed: SmartScreen warns about it on other PCs. Name a certificate in ICEBOW_WIN_SIGN_CERT (see --help).'
}

if ($Mode -eq 'debug') {
    if (Test-RunsUnder (Join-Path $DebugApp 'icebowd.exe')) { Start-Replace } else { Set-DebugApp }
    exit 0
}

$Release = "$Name-$Version-windows-$Arch"
# The updater finds its archive by Rust's name of the processor (nsh's `platform()`), not the
# installer's.
$Zip = Join-Path $Out "$Name-$Version-windows-$(($Triple -split '-')[0]).zip"
if (Test-Path -LiteralPath $Zip) { Remove-Item -LiteralPath $Zip -Force }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($Built, $Zip, [IO.Compression.CompressionLevel]::Optimal, $true)

# What reads a backtrace of this release later (scripts/read-backtrace.sh): each program with the
# .pdb it names, which is under the name Cargo built it as.
$SymbolsDir = Join-Path $Out 'symbols'
if (Test-Path -LiteralPath $SymbolsDir) { Remove-Item -LiteralPath $SymbolsDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $SymbolsDir | Out-Null
$SymbolRoots = @($Target, (Join-Path $Stage '.nsh\rust-describe\target') |
    Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -Unique)
foreach ($program in "$Name.exe", 'icebowd.exe') {
    $path = Join-Path $Built $program
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($path))
    if ($text -notmatch '(?s)RSDS.{20}([^\0]{1,1024}\.pdb)\0') { Stop-Build "$program names no .pdb, so a crash of this release could not be read." }
    $pdb = Split-Path -Leaf $Matches[1]
    $found = if ($SymbolRoots.Count -gt 0) {
        Get-ChildItem -Path $SymbolRoots -Recurse -Filter $pdb -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\(release|runner)\\' } | Sort-Object LastWriteTimeUtc | Select-Object -Last 1
    }
    if (-not $found) { Stop-Build "the symbols of $program, $pdb, are not in $($SymbolRoots -join ', ')" }
    Copy-Item -LiteralPath $path, $found.FullName -Destination $SymbolsDir
}
$SymbolsZip = Join-Path $Out "$Release-symbols.zip"
if (Test-Path -LiteralPath $SymbolsZip) { Remove-Item -LiteralPath $SymbolsZip -Force }
[IO.Compression.ZipFile]::CreateFromDirectory($SymbolsDir, $SymbolsZip)

$Script = Join-Path $Package "$Name.iss"
$InnoSetup = Find-InnoSetup
if ((Test-Path -LiteralPath $Script) -and $InnoSetup) {
    Write-Host 'Making the installer'
    # The host outlives the app's window, so uninstalling stops it first; `stop` also takes it out
    # of the programs started at sign-in.
    Add-Content -LiteralPath $Script -Encoding UTF8 -Value @(
        '', '[UninstallRun]',
        'Filename: "{app}\icebowd.exe"; Parameters: "stop"; Flags: runhidden waituntilterminated; RunOnceId: "StopHost"')
    $Setup = Join-Path $Out "$Release-setup.exe"
    if (Test-Path -LiteralPath $Setup) { Remove-Item -LiteralPath $Setup -Force }
    Invoke-Logged $InnoSetup @('/Q', "/O$Out", "/F$Release-setup", $Script)
    if ($Certificate) { Add-Signatures @($Setup) }
    Write-Host "Built $Setup"
} else {
    Write-Host 'No installer: making one takes Inno Setup 6, from https://jrsoftware.org/isinfo.php'
}
Write-Host "Built $Zip"
