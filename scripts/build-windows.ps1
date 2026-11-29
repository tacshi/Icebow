# Builds Tern for this PC, with a PC's icon (src/app_icon/ink-windows.png, rounded out to its
# edges: nsh.json's is square, for a phone's system to round).
#
#   scripts\build-windows.ps1 debug     build\Tern-<arch>-debug\Tern.exe, to run on this PC
#   scripts\build-windows.ps1 release   build\Tern-<version>-windows-<arch>-setup.exe, and the
#                                       same programs as a .zip, for nsh's updater
#
# Both are the same programs, which `nsh package` and Cargo build optimized; they differ in how
# they are signed and handed over. Each carries its host, ternd.exe, beside its own program: the
# app starts it from there whenever it finds none. A debug app that is running is closed before
# it is replaced, and so is a host that runs from it. The installer takes Inno Setup 6
# (https://jrsoftware.org/isinfo.php); without it a release is only the .zip.
#
# Signing: TERN_WIN_SIGN_CERT names a code signing certificate, by its thumbprint in the
# certificate store or as a .pfx file (its password in TERN_WIN_SIGN_PASSWORD), and signtool
# from the Windows SDK signs the programs and the installer with it. Unset, nothing is signed,
# and SmartScreen warns about a release on other PCs. A release's signatures are timestamped by
# TERN_WIN_TIMESTAMP (default http://timestamp.digicert.com) and must be trusted on this PC.
#
# Runs in Windows PowerShell 5.1 and PowerShell 7.

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Out = Join-Path $Root 'build'
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }

function Stop-Build([string]$Why) {
    [Console]::Error.WriteLine("Error: $Why")
    exit 1
}
trap { Stop-Build "$_" }

$Mode = if ($args.Count -gt 0) { "$($args[0])" } else { '' }
if ($Mode -in '-h', '--help', '/?') {
    Get-Content -LiteralPath $PSCommandPath -TotalCount 20 | ForEach-Object { $_ -replace '^# ?', '' }
    exit 0
}
if ($Mode -notin 'debug', 'release' -or $args.Count -gt 1) {
    Stop-Build 'usage: scripts\build-windows.ps1 debug|release (see --help)'
}
if ([Environment]::OSVersion.Platform -ne 'Win32NT') { Stop-Build 'a Windows build runs on Windows.' }
foreach ($needed in 'nsh', 'cargo', 'rustc') {
    if (-not (Get-Command $needed -ErrorAction SilentlyContinue)) {
        Stop-Build "the $needed command is needed. nsh: https://nsh.dev; Cargo and rustc: https://rustup.rs"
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

# nsh builds the app on the crates of its own version, whatever Cargo.toml asks for: an older
# nsh fails on features it lacks, or builds Tern on an nsh it was not written for.
$Locked = Select-String -LiteralPath (Join-Path $Root 'Cargo.lock') -Pattern '^name = "nsh-core"$' -Context 0, 1
$Wanted = if ($Locked) { $Locked.Context.PostContext[0] -replace '^version = "(.+)"$', '$1' }
$Have = ("$(& nsh --version)" -split ' ')[1]
if ($Wanted -and $Have -ne $Wanted) {
    Stop-Build ("nsh $Have is installed, and Tern is built on nsh $Wanted. Install that one, then build again:`n" +
        "  `$env:NSH_VERSION = 'v$Wanted'; irm https://nsh.dev/install.ps1 | iex")
}

$Log = Join-Path $Out "logs\windows-$Mode.log"
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Log) | Out-Null
[IO.File]::WriteAllText($Log, '')

# Runs a step with its output in the log, and shows the end of the log if it fails.
function Invoke-Logged([string]$Program, [string[]]$Arguments) {
    $previous = $ErrorActionPreference
    $encoding = [Console]::OutputEncoding
    # Lines on stderr are only lines here (Cargo prints its progress there), and they are UTF-8.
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

# nsh package reuses the app's programs it built before (target\**\nsh-app-*) however the code
# changed since, so a package could ship old code. Those whose sources (their Cargo dep-info),
# Cargo.lock, Cargo.toml or nsh.json changed since they were built are removed: nsh builds them
# again, and Cargo only what changed.
function Remove-StaleBuilds {
    $sep = [string][char]0x1f
    $removed = $false
    $infos = Get-ChildItem -Path "$Target\*\nsh-app-*.d", "$Target\*\*\nsh-app-*.d" -File -ErrorAction SilentlyContinue
    foreach ($info in $infos) {
        # "<output>: <source> <source> ...", with spaces in paths escaped. A drive's colon is
        # followed by a backslash, so the first ": " ends the output.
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

# The Program Files folders, both on a 64-bit PC.
function Get-ProgramFolders {
    @(${env:ProgramFiles(x86)}, $env:ProgramFiles) | Where-Object { $_ } | Select-Object -Unique
}

# The newest signtool: on the path, else the Windows SDK's for this PC's processor.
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

# Inno Setup's compiler: on the path, else where its installer put it, for this user or all.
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

# Closes what runs from `$Program`, matched by its whole path: asked to close as its window's
# close button asks, and ended if it has no window or is still there 5 seconds later.
function Stop-Running([string]$Program, [string]$What) {
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Program })
    if ($running.Count -eq 0) { return }
    Write-Host "Closing $What"
    foreach ($process in $running) {
        if ($process.CloseMainWindow() -and $process.WaitForExit(5000)) { continue }
        try { $process.Kill(); $process.WaitForExit() } catch { if (-not $process.HasExited) { throw } }
    }
}

$Certificate = $env:TERN_WIN_SIGN_CERT
if ($Certificate) {
    $SignTool = Find-SignTool
    if (-not $SignTool) { Stop-Build 'signing takes signtool, from the Windows SDK: https://developer.microsoft.com/windows/downloads/windows-sdk' }
    $Signing = @('sign', '/fd', 'SHA256')
    if (Test-Path -LiteralPath $Certificate -PathType Leaf) {
        $Signing += '/f', (Resolve-Path -LiteralPath $Certificate).Path
        if ($env:TERN_WIN_SIGN_PASSWORD) { $Signing += '/p', $env:TERN_WIN_SIGN_PASSWORD }
    } else {
        $Signing += '/sha1', ($Certificate -replace '\s', '')
    }
    if ($Mode -eq 'release') {
        $Timestamp = if ($env:TERN_WIN_TIMESTAMP) { $env:TERN_WIN_TIMESTAMP } else { 'http://timestamp.digicert.com' }
        $Signing += '/tr', $Timestamp, '/td', 'SHA256'
    }
}

# Signs `$Files` with the certificate named, and checks a release's signatures as another PC
# would.
function Add-Signatures([string[]]$Files) {
    Invoke-Logged $SignTool ($Signing + $Files)
    if ($Mode -eq 'release') { Invoke-Logged $SignTool (@('verify', '/pa') + $Files) }
}

Write-Host "Building $Name $Version for Windows ($Arch, $Mode)"
$Package = Join-Path $Out 'nsh\windows'
if (Test-Path -LiteralPath $Package) { Remove-Item -LiteralPath $Package -Recurse -Force }
Remove-StaleBuilds
Push-Location $Root
try {
    Invoke-Logged 'nsh' @('package', '--target', 'windows', '--out', $Package, '--icon', (Join-Path $Root 'src\app_icon\ink-windows.png'))
    Write-Host 'Building its host, ternd'
    Invoke-Logged 'cargo' @('build', '--release', '-p', 'ternd')
} finally {
    Pop-Location
}
$Built = Join-Path $Package $Name
if (-not (Test-Path -LiteralPath (Join-Path $Built "$Name.exe") -PathType Leaf)) { Stop-Build "nsh package made no $Built\$Name.exe" }
Copy-Item -LiteralPath (Join-Path $Target 'release\ternd.exe') -Destination $Built

if ($Certificate) {
    Write-Host "Signing with $(Split-Path -Leaf $Certificate)"
    Add-Signatures @("$Name.exe", 'ternd.exe' | ForEach-Object { Join-Path $Built $_ })
} elseif ($Mode -eq 'release') {
    Write-Host 'Not signed: SmartScreen warns about it on other PCs. Name a certificate in TERN_WIN_SIGN_CERT (see --help).'
}

if ($Mode -eq 'debug') {
    $DebugApp = Join-Path $Out "$Name-$Arch-debug"
    Stop-Running (Join-Path $DebugApp "$Name.exe") 'the debug app, which is running'
    Stop-Running (Join-Path $DebugApp 'ternd.exe') 'the host that runs from the debug app'
    if (Test-Path -LiteralPath $DebugApp) { Remove-Item -LiteralPath $DebugApp -Recurse -Force }
    Copy-Item -LiteralPath $Built -Destination $DebugApp -Recurse
    Write-Host "Built $DebugApp\$Name.exe"
    exit 0
}

$Release = "$Name-$Version-windows-$Arch"
# As nsh packages it, so that nsh's updater takes it: the app's folder, in a .zip.
$Zip = Join-Path $Out "$Release.zip"
if (Test-Path -LiteralPath $Zip) { Remove-Item -LiteralPath $Zip -Force }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($Built, $Zip, [IO.Compression.CompressionLevel]::Optimal, $true)

# nsh wrote the installer's script beside the app's folder; made again from it, the installer
# has the host in it too.
$Script = Join-Path $Package "$Name.iss"
$InnoSetup = Find-InnoSetup
if ((Test-Path -LiteralPath $Script) -and $InnoSetup) {
    Write-Host 'Making the installer'
    $Setup = Join-Path $Out "$Release-setup.exe"
    if (Test-Path -LiteralPath $Setup) { Remove-Item -LiteralPath $Setup -Force }
    Invoke-Logged $InnoSetup @('/Q', "/O$Out", "/F$Release-setup", $Script)
    if ($Certificate) { Add-Signatures @($Setup) }
    Write-Host "Built $Setup"
} else {
    Write-Host 'No installer: making one takes Inno Setup 6, from https://jrsoftware.org/isinfo.php'
}
Write-Host "Built $Zip"
