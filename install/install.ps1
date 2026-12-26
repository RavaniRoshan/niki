<#
.SYNOPSIS
    Niki Agent installer for Windows.

.DESCRIPTION
    Installs a prebuilt, self-contained `niki.exe`. There is no language runtime
    and no package resolution at install time: the release archive holds one
    executable, and the release's SHA256SUMS proves it before anything is
    written to the prefix.

    A downloaded or local archive is verified against SHA256SUMS before it is
    unpacked, the unpacked binary is checked with `--version` before the
    existing executable is replaced, and the replacement is a single rename in
    the prefix. A failure or interruption leaves the previous binary in place.

.PARAMETER Prefix
    Install location. Defaults to $env:LOCALAPPDATA\niki (or $env:NIKI_PREFIX).

.PARAMETER Version
    Release to install, without the leading v. Defaults to the latest release
    (or $env:NIKI_VERSION).

.PARAMETER Archive
    Install from this local zip instead of downloading a release. Needs a
    SHA256SUMS file beside it unless -AllowUnverifiedLocal is passed.

.PARAMETER AllowUnverifiedLocal
    Explicit opt-in to install a local archive or an extracted sibling binary
    without a SHA256SUMS file beside it. Same as setting
    $env:NIKI_ALLOW_UNVERIFIED_LOCAL = '1'.

.EXAMPLE
    irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex

.EXAMPLE
    .\install.ps1 -Prefix C:\Tools\niki
#>

[CmdletBinding()]
param(
    [string] $Prefix = '',
    [string] $Version = '',
    [string] $Archive = '',
    [switch] $AllowUnverifiedLocal
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not $Prefix) {
    $Prefix = if ($env:NIKI_PREFIX) { $env:NIKI_PREFIX } else { "$env:LOCALAPPDATA\niki" }
}
if (-not $Version -and $env:NIKI_VERSION) { $Version = $env:NIKI_VERSION }

# `$MyInvocation.MyCommand.Path` has no `Path` property inside a function under
# StrictMode, so resolve the script's directory once at script scope. When the
# script arrives through `iex` (the documented one-liner) this is empty and the
# install falls back to the release download.
$ScriptDir = if ($PSCommandPath) { Split-Path -Parent $PSCommandPath } else { '' }
$Repo = 'RavaniRoshan/niki'
$BinDir = Join-Path $Prefix 'bin'
$ExpectedVersion = ''
if ($Version) {
    $ExpectedVersion = $Version.TrimStart('v')
    if ($ExpectedVersion -notmatch '^[0-9A-Za-z._-]+$') {
        throw "error: Version is not a valid version: $Version"
    }
}

function Write-Step { param([string] $Message) Write-Host "  $Message" -ForegroundColor Cyan }
function Write-Warn { param([string] $Message) Write-Host "warning: $Message" -ForegroundColor Yellow }
function Fail { param([string] $Message) throw "error: $Message" }

function Get-Sha256 {
    param([string] $Path)
    (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Assert-Checksum {
    <# Verify a file against the release's SHA256SUMS before it is used. #>
    param([string] $File, [string] $SumsPath, [string] $Name)
    if (-not (Test-Path -LiteralPath $SumsPath)) { Fail "checksum file not found: $SumsPath" }
    $expected = $null
    foreach ($line in (Get-Content -LiteralPath $SumsPath)) {
        $parts = $line -split '\s+', 2
        if ($parts.Count -eq 2 -and $parts[1].Trim().TrimStart('*') -eq $Name) {
            $expected = $parts[0].Trim().ToLowerInvariant()
            break
        }
    }
    if (-not $expected) { Fail "SHA256SUMS has no entry for $Name" }
    if ($expected -notmatch '^[0-9a-f]{64}$') { Fail "SHA256SUMS has a malformed digest for $Name" }
    $actual = Get-Sha256 $File
    if ($actual -ne $expected) {
        Fail "checksum mismatch for $Name (expected $expected, got $actual)"
    }
    Write-Step "verified $Name"
}

function Assert-LocalOrOptIn {
    <# A local archive or extracted sibling binary needs a checksum beside it
       unless the caller explicitly opted into an unverified local file. #>
    param([string] $File, [string] $Name)
    $sums = Join-Path (Split-Path -Parent $File) 'SHA256SUMS'
    if (Test-Path -LiteralPath $sums) {
        Assert-Checksum $File $sums $Name
        return
    }
    if ($AllowUnverifiedLocal -or $env:NIKI_ALLOW_UNVERIFIED_LOCAL -eq '1') {
        Write-Warn "installing $Name without a checksum (unverified local opt-in)"
        return
    }
    Fail "no SHA256SUMS beside $Name; refusing to install an unverified local file. Place the release's SHA256SUMS beside it, or pass -AllowUnverifiedLocal (or set NIKI_ALLOW_UNVERIFIED_LOCAL=1) to accept it as-is."
}

function Get-VersionFromName {
    <# `niki-<version>-windows-x86_64[.zip]` carries the release version. #>
    param([string] $Name)
    foreach ($suffix in @('-windows-x86_64.zip', '-windows-x86_64')) {
        if ($Name.StartsWith('niki-') -and $Name.EndsWith($suffix)) {
            $value = $Name.Substring(5, $Name.Length - 5 - $suffix.Length)
            if ($value) { return $value }
        }
    }
    return ''
}

$script:TempDirs = New-Object System.Collections.ArrayList
function New-TempDir {
    param([string] $Stem)
    $path = Join-Path ([System.IO.Path]::GetTempPath()) ($Stem + [guid]::NewGuid().ToString('n'))
    New-Item -ItemType Directory -Path $path -Force | Out-Null
    [void]$script:TempDirs.Add($path)
    return $path
}

function Invoke-Download {
    param([string] $Uri, [string] $OutFile)
    try {
        if ($PSVersionTable.PSVersion.Major -lt 6) {
            Invoke-WebRequest -Uri $Uri -OutFile $OutFile -UseBasicParsing
        }
        else {
            Invoke-WebRequest -Uri $Uri -OutFile $OutFile
        }
    }
    catch {
        Fail "could not download $Uri (${_})"
    }
}

function Get-ReleaseJson {
    param([string] $Uri)
    try {
        if ($PSVersionTable.PSVersion.Major -lt 6) {
            return Invoke-RestMethod -Uri $Uri -UseBasicParsing
        }
        return Invoke-RestMethod -Uri $Uri
    }
    catch {
        Fail "could not read release metadata from $Uri (${_})"
    }
}

function Resolve-Archive {
    <# Prefer an archive beside this script; fall back to the named release. #>
    if ($Archive) {
        if (-not (Test-Path -LiteralPath $Archive -PathType Leaf)) { Fail "archive does not exist: $Archive" }
        $resolved = (Resolve-Path -LiteralPath $Archive).Path
        $fileName = Split-Path -Leaf $resolved
        Assert-LocalOrOptIn $resolved $fileName
        return @{ Path = $resolved; Version = (Get-VersionFromName $fileName) }
    }

    if ($ScriptDir) {
        # An extracted release archive holds the installer beside the binary;
        # that binary is already the one the archive shipped.
        $sibling = Join-Path $ScriptDir 'niki.exe'
        if (Test-Path -LiteralPath $sibling -PathType Leaf) {
            Assert-LocalOrOptIn $sibling 'niki.exe'
            $dirName = Split-Path -Leaf $ScriptDir
            return @{ Path = $sibling; Version = (Get-VersionFromName $dirName) }
        }
    }

    if ($ScriptDir) {
        $local = Get-ChildItem -LiteralPath $ScriptDir -Filter 'niki-*-windows-x86_64.zip' -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($local) {
            Assert-LocalOrOptIn $local.FullName $local.Name
            return @{ Path = $local.FullName; Version = (Get-VersionFromName $local.Name) }
        }
    }

    Write-Step 'no archive alongside the installer; downloading the release'
    $uri = if ($Version) {
        "https://api.github.com/repos/$Repo/releases/tags/v$($Version.TrimStart('v'))"
    } else {
        "https://api.github.com/repos/$Repo/releases/latest"
    }
    $release = Get-ReleaseJson $uri
    $asset = $release.assets |
        Where-Object { $_.name -like 'niki-*-windows-x86_64.zip' } |
        Select-Object -First 1
    if (-not $asset) { Fail 'this release publishes no windows-x86_64 artifact' }

    $sums = $release.assets |
        Where-Object { $_.name -eq 'SHA256SUMS' } |
        Select-Object -First 1
    if (-not $sums) { Fail 'this release publishes no SHA256SUMS; refusing to install an unverified archive' }

    $tmp = New-TempDir 'niki-install-'
    $sumsPath = Join-Path $tmp 'SHA256SUMS'
    $zipPath = Join-Path $tmp $asset.name
    Invoke-Download $sums.browser_download_url $sumsPath
    Invoke-Download $asset.browser_download_url $zipPath
    Assert-Checksum $zipPath $sumsPath $asset.name
    return @{ Path = $zipPath; Version = (Get-VersionFromName $asset.name) }
}

function Expand-ValidatedZip {
    <# Reject absolute paths, parent traversal and symlinks before expanding. #>
    param([string] $ZipPath, [string] $Stage)
    if (-not ('System.IO.Compression.ZipFile' -as [type])) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
    }
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName
            if (-not $name) { continue }
            if ($name.StartsWith('/') -or $name.StartsWith('\')) {
                Fail "archive contains an absolute path: $name"
            }
            if ($name.Contains(':')) {
                Fail "archive contains an invalid path: $name"
            }
            if ($name -match '(^|[\\/])\.\.([\\/]|$)') {
                Fail "archive contains a parent path: $name"
            }
            $mode = ($entry.ExternalAttributes -shr 16) -band 0xF000
            if ($mode -eq 0xA000) {
                Fail "archive contains a symbolic link: $name"
            }
        }
    }
    finally {
        $zip.Dispose()
    }
    try {
        Expand-Archive -LiteralPath $ZipPath -DestinationPath $Stage -Force
    }
    catch {
        Fail "could not unpack $(Split-Path -Leaf $ZipPath) (${_})"
    }
}

function Install-Binary {
    param([string] $Binary, [string] $VersionToVerify)
    if (Test-Path -LiteralPath $Prefix) {
        if (-not (Test-Path -LiteralPath $Prefix -PathType Container)) {
            Fail "could not create $BinDir (prefix is not a directory: $Prefix)"
        }
    }
    try {
        New-Item -ItemType Directory -Path $Prefix -Force -ErrorAction Stop | Out-Null
    }
    catch {
        Fail "could not create $Prefix (${_})"
    }
    if (Test-Path -LiteralPath $BinDir) {
        if (-not (Test-Path -LiteralPath $BinDir -PathType Container)) {
            Fail "could not create $BinDir (path is not a directory)"
        }
    }
    try {
        New-Item -ItemType Directory -Path $BinDir -Force -ErrorAction Stop | Out-Null
    }
    catch {
        Fail "could not create $BinDir (${_})"
    }
    if (-not (Test-Path -LiteralPath $BinDir -PathType Container)) {
        Fail "could not create $BinDir"
    }

    # Stage beside the destination so the final replacement is one rename.
    $staged = Join-Path $BinDir ('.niki-install.' + [guid]::NewGuid().ToString('n') + '.exe')
    try {
        try {
            Copy-Item -LiteralPath $Binary -Destination $staged -Force -ErrorAction Stop
        }
        catch {
            Fail "could not stage the new binary in $BinDir (${_})"
        }
        $eap = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $output = & $staged --version 2>&1
            $exitCode = $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $eap
        }
        if ($exitCode -ne 0) {
            Fail "the candidate binary failed to run: $($output -join ' ')"
        }
        $text = ($output -join "`n").Trim()
        if ($VersionToVerify) {
            $actual = ($text -split '\s+')[1]
            if ($actual -ne $VersionToVerify) {
                Fail "the candidate binary reports version '$actual', expected '$VersionToVerify'"
            }
        }
        $target = Join-Path $BinDir 'niki.exe'
        try {
            Move-Item -LiteralPath $staged -Destination $target -Force
        }
        catch {
            Fail "could not replace $target (is niki.exe still running?) (${_})"
        }
        $staged = $null

        Write-Output $text
        Write-Host ''
        Write-Step "installed to $Prefix"
        if (($env:Path -split ';') -notcontains $BinDir) {
            $env:Path = if ($env:Path) { "$BinDir;$env:Path" } else { $BinDir }
            Write-Step "added to PATH for this session"
        }
        Write-Step "add to PATH permanently: add $BinDir to your user PATH"
    }
    finally {
        if ($staged -and (Test-Path -LiteralPath $staged)) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
        }
    }
}

function Install-Niki {
    $resolved = Resolve-Archive
    if ($ExpectedVersion -and $resolved.Version -and $ExpectedVersion -ne $resolved.Version) {
        Fail "Version $ExpectedVersion does not match $(Split-Path -Leaf $resolved.Path)"
    }
    $expected = if ($ExpectedVersion) { $ExpectedVersion } else { $resolved.Version }
    Write-Step "installing $(Split-Path -Leaf $resolved.Path)"

    # An extracted release archive holds the binary beside `install.ps1`; that
    # file is already the binary the archive shipped, not a zip to unpack.
    if ($resolved.Path -match '\.exe$') {
        Install-Binary $resolved.Path $expected
        return
    }

    $stage = New-TempDir 'niki-stage-'
    Expand-ValidatedZip $resolved.Path $stage
    $binary = Get-ChildItem -LiteralPath $stage -Filter 'niki.exe' -Recurse -File |
        Select-Object -First 1
    if (-not $binary) { Fail 'archive contained no niki.exe' }
    Install-Binary $binary.FullName $expected
}

try {
    Install-Niki
}
finally {
    foreach ($dir in $script:TempDirs) {
        if ($dir -and (Test-Path -LiteralPath $dir)) {
            Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
