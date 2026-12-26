# Regression tests for install/install.ps1.
#
# Run on Windows (Windows PowerShell 5.1 or PowerShell 7):
#   powershell -NoProfile -ExecutionPolicy Bypass -File install\tests\install-ps1.test.ps1
#
# Every case uses disposable prefix, HOME and temp directories. A small native
# fixture executable is compiled with the .NET Framework csc.exe shipped with
# Windows, and archives/checksums are built in the case directory. Nothing
# touches the network or the real user profile.

$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$Install = Join-Path $Root 'install.ps1'
$HostExe = if ($PSVersionTable.PSEdition -and $PSVersionTable.PSEdition -eq 'Core') {
    Join-Path $PSHOME 'pwsh.exe'
} else {
    Join-Path $PSHOME 'powershell.exe'
}
$Csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path -LiteralPath $Csc)) {
    $Csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework\v4.0.30319\csc.exe'
}
if (-not (Test-Path -LiteralPath $Csc)) {
    Write-Host 'install-ps1 tests need .NET Framework csc.exe; not found' -ForegroundColor Red
    exit 3
}

$TmpRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('niki-install-ps-test-' + [guid]::NewGuid().ToString('n'))
New-Item -ItemType Directory -Path $TmpRoot -Force | Out-Null

$script:Pass = 0
$script:Fail = 0
$script:Case = $null
$script:CaseName = ''
$script:LastOut = ''
$script:LastCode = 0
$script:LastError = ''

function Say { param([string]$Message) Write-Host $Message }
function Ok { param([string]$Message) $script:Pass++; Write-Host "  ok   $Message" }
function Bad {
    param([string]$Message)
    $script:Fail++
    Write-Host "  FAIL $($script:CaseName): $Message" -ForegroundColor Red
    if ($script:LastOut) {
        Write-Host '  --- output ---' -ForegroundColor Red
        ($script:LastOut -split "`n" | Select-Object -First 40) | ForEach-Object { Write-Host "  | $_" -ForegroundColor Red }
        Write-Host '  --- end ---' -ForegroundColor Red
    }
}
function Assert-True { param([string]$Message, [bool]$Condition)
    if ($Condition) { Ok $Message } else { Bad $Message }
}
function Assert-Ok { param([string]$Message)
    if ($script:LastCode -eq 0) { Ok $Message } else { Bad "$Message (exit $($script:LastCode))" }
}
function Assert-Fail { param([string]$Message)
    if ($script:LastCode -ne 0) { Ok $Message } else { Bad "$Message (expected failure, got exit 0)" }
}
function Assert-Contains { param([string]$Message, [string]$Needle)
    if ($script:LastOut -like "*$Needle*") { Ok $Message } else { Bad "$Message (missing: $Needle)" }
}
function Assert-FileContains { param([string]$Message, [string]$Needle, [string]$Path)
    if ((Get-Content -Raw -LiteralPath $Path) -like "*$Needle*") { Ok $Message } else { Bad "$Message (missing '$Needle' in $Path)" }
}
function Assert-Absent { param([string]$Message, [string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { Ok $Message } else { Bad "$Message (unexpected: $Path)" }
}
function Assert-Version { param([string]$Message, [string]$Exe, [string]$Version)
    if (-not (Test-Path -LiteralPath $Exe)) { Bad "$Message (missing: $Exe)"; return }
    $eap = $ErrorActionPreference
    try { $ErrorActionPreference = 'Continue'; $got = (& $Exe --version 2>&1 | Out-String).Trim(); $code = $LASTEXITCODE }
    finally { $ErrorActionPreference = $eap }
    if ($code -eq 0 -and $got -eq "niki $Version") { Ok $Message } else { Bad "$Message (got '$got', exit $code)" }
}
function Assert-TmpClean { param([string]$Message)
    $left = @(Get-ChildItem -LiteralPath $script:Case.Tmp -Force -ErrorAction SilentlyContinue)
    if ($left.Count -eq 0) { Ok $Message } else { Bad "$Message (leftover: $($left.Name -join ', '))" }
}
function Assert-BinClean { param([string]$Message)
    $bin = Join-Path $script:Case.Prefix 'bin'
    $left = @(Get-ChildItem -LiteralPath $bin -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '.niki-install.*' })
    if ($left.Count -eq 0) { Ok $Message } else { Bad "$Message (leftover: $($left.Name -join ', '))" }
}

function Start-Case {
    param([string]$Name)
    $script:CaseName = $Name
    $safe = ($Name -replace '[^A-Za-z0-9]', '_')
    $script:Case = [pscustomobject]@{
        Dir    = Join-Path $TmpRoot $safe
        Home   = Join-Path (Join-Path $TmpRoot $safe) 'home'
        Prefix = Join-Path (Join-Path $TmpRoot $safe) 'prefix'
        Tmp    = Join-Path (Join-Path $TmpRoot $safe) 'tmp'
        Assets = Join-Path (Join-Path $TmpRoot $safe) 'assets'
        Local  = Join-Path (Join-Path $TmpRoot $safe) 'local'
    }
    foreach ($p in @($script:Case.Dir, $script:Case.Home, $script:Case.Prefix, $script:Case.Tmp, $script:Case.Assets, $script:Case.Local)) {
        New-Item -ItemType Directory -Path $p -Force | Out-Null
    }
    $script:LastOut = ''
    $script:LastCode = 0
    $script:LastError = ''
    Write-Host "== $Name"
}

function Get-Sha256 { param([string]$Path) (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }

function New-FakeExe {
    param([string]$Path, [string]$Version)
    $source = Join-Path $script:Case.Assets ('fake-' + [guid]::NewGuid().ToString('n') + '.cs')
    $code = @"
using System;
class P {
    static int Main(string[] args) {
        if (args.Length > 0 && args[0] == "--version") { Console.WriteLine("niki $Version"); return 0; }
        Console.WriteLine("fake niki $Version");
        return 0;
    }
}
"@
    Set-Content -LiteralPath $source -Value $code -Encoding Ascii
    $eap = $ErrorActionPreference
    try { $ErrorActionPreference = 'Continue'; $out = & $Csc /nologo /target:exe "/out:$Path" $source 2>&1; $code = $LASTEXITCODE }
    finally { $ErrorActionPreference = $eap }
    if ($code -ne 0) { throw "csc failed: $($out -join ' ')" }
    Remove-Item -LiteralPath $source -Force -ErrorAction SilentlyContinue
}

function New-ZipFixture {
    param([string]$Version, [string]$BinaryVersion = $Version)
    $dirName = "niki-$Version-windows-x86_64"
    $dir = Join-Path $script:Case.Assets $dirName
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    New-FakeExe (Join-Path $dir 'niki.exe') $BinaryVersion
    Set-Content -LiteralPath (Join-Path $dir 'README.md') -Value 'readme' -Encoding Ascii
    $zip = Join-Path $script:Case.Assets "$dirName.zip"
    Compress-Archive -Path $dir -DestinationPath $zip -Force
    Remove-Item -LiteralPath $dir -Recurse -Force
    $sums = Join-Path $script:Case.Assets 'SHA256SUMS'
    $line = "$(Get-Sha256 $zip)  $dirName.zip"
    if (Test-Path -LiteralPath $sums) { Add-Content -LiteralPath $sums -Value $line -Encoding Ascii }
    else { Set-Content -LiteralPath $sums -Value $line -Encoding Ascii }
    return $zip
}

function New-MaliciousZip {
    param([string]$Path, [string]$Kind)
    if (-not ('System.IO.Compression.ZipArchive' -as [type])) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
    }
    $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Create)
    try {
        $zip = New-Object -TypeName System.IO.Compression.ZipArchive -ArgumentList $fs, ([System.IO.Compression.ZipArchiveMode]::Create)
        try {
            $entry = $zip.CreateEntry('niki-2.11.0-beta.1-windows-x86_64/niki.exe')
            $s = $entry.Open()
            $bytes = [Text.Encoding]::UTF8.GetBytes('fake')
            $s.Write($bytes, 0, $bytes.Length)
            $s.Dispose()
            switch ($Kind) {
                'traversal' {
                    $e = $zip.CreateEntry('../escape.txt')
                    $s = $e.Open(); $b = [Text.Encoding]::UTF8.GetBytes('escape'); $s.Write($b, 0, $b.Length); $s.Dispose()
                }
                'absolute' {
                    $e = $zip.CreateEntry('/absolute.txt')
                    $s = $e.Open(); $b = [Text.Encoding]::UTF8.GetBytes('absolute'); $s.Write($b, 0, $b.Length); $s.Dispose()
                }
                'symlink' {
                    $e = $zip.CreateEntry('link')
                    $e.ExternalAttributes = [int32]::Parse('-1577123840')
                }
            }
        }
        finally { $zip.Dispose() }
    }
    finally { $fs.Dispose() }
}

function Invoke-ChildInstaller {
    <# Runs install.ps1 as a child process with a disposable environment. #>
    param([string]$ScriptPath = $Install, [string[]]$Arguments = @(), [hashtable]$EnvVars = @{})
    $saved = @{}
    foreach ($k in @('TEMP', 'TMP', 'NIKI_PREFIX', 'NIKI_VERSION', 'NIKI_ARCHIVE', 'NIKI_ALLOW_UNVERIFIED_LOCAL')) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k)
    }
    try {
        $env:TEMP = $script:Case.Tmp
        $env:TMP = $script:Case.Tmp
        $env:NIKI_PREFIX = $null
        $env:NIKI_VERSION = $null
        $env:NIKI_ARCHIVE = $null
        $env:NIKI_ALLOW_UNVERIFIED_LOCAL = $null
        foreach ($k in $EnvVars.Keys) {
            if ($null -eq $EnvVars[$k] -or $EnvVars[$k] -eq '') { [Environment]::SetEnvironmentVariable($k, $null) }
            else { [Environment]::SetEnvironmentVariable($k, [string]$EnvVars[$k]) }
        }
        $argList = @('-NoProfile', '-NonInteractive', '-File', $ScriptPath) + $Arguments
        $eap = $ErrorActionPreference
        try { $ErrorActionPreference = 'Continue'; $out = & $HostExe @argList 2>&1; $script:LastCode = $LASTEXITCODE }
        finally { $ErrorActionPreference = $eap }
        $script:LastOut = ($out | Out-String)
    }
    finally {
        foreach ($k in $saved.Keys) {
            [Environment]::SetEnvironmentVariable($k, $saved[$k])
        }
    }
}

function Invoke-InProcessInstaller {
    <# Runs the installer source through Invoke-Expression so stub functions for
       Invoke-RestMethod / Invoke-WebRequest can serve fixture release metadata. #>
    param([hashtable]$EnvVars = @{})
    $saved = @{}
    foreach ($k in @('TEMP', 'TMP', 'NIKI_PREFIX', 'NIKI_VERSION', 'NIKI_ARCHIVE', 'NIKI_ALLOW_UNVERIFIED_LOCAL')) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k)
    }
    $script:LastOut = ''
    $script:LastCode = 0
    try {
        $env:TEMP = $script:Case.Tmp
        $env:TMP = $script:Case.Tmp
        $env:NIKI_PREFIX = $script:Case.Prefix
        $env:NIKI_VERSION = $null
        $env:NIKI_ARCHIVE = $null
        $env:NIKI_ALLOW_UNVERIFIED_LOCAL = $null
        foreach ($k in $EnvVars.Keys) {
            if ($null -eq $EnvVars[$k] -or $EnvVars[$k] -eq '') { [Environment]::SetEnvironmentVariable($k, $null) }
            else { [Environment]::SetEnvironmentVariable($k, [string]$EnvVars[$k]) }
        }
        $source = Get-Content -Raw -LiteralPath $Install
        try {
            $captured = & { Invoke-Expression $source } *>&1
            $script:LastOut = ($captured | Out-String)
            $script:LastCode = 0
        }
        catch {
            $script:LastCode = 1
            $script:LastError = $_.Exception.Message
            $script:LastOut = $_.Exception.Message
        }
    }
    finally {
        foreach ($k in $saved.Keys) {
            [Environment]::SetEnvironmentVariable($k, $saved[$k])
        }
    }
}

function Write-Metadata {
    param([string]$Version)
    $dirName = "niki-$Version-windows-x86_64"
    $base = "https://github.com/RavaniRoshan/niki/releases/download/v$Version"
    $meta = @{
        tag_name = "v$Version"
        assets   = @(
            @{ name = "$dirName.zip"; browser_download_url = "$base/$dirName.zip" }
            @{ name = 'SHA256SUMS'; browser_download_url = "$base/SHA256SUMS" }
        )
    }
    $path = Join-Path $script:Case.Assets 'meta.json'
    $meta | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $path -Encoding Utf8
    return $path
}

# --- functions that stub the network for in-process download cases -----------

$script:StubMode = 'ok'
$script:StubAssetDir = ''
$script:StubMeta = ''

function global:Invoke-RestMethod {
    param([string]$Uri, [switch]$UseBasicParsing)
    if ($script:StubMode -eq 'fail_metadata') { throw 'The remote server returned an error: (404) Not Found.' }
    if (-not $script:StubMeta -or -not (Test-Path -LiteralPath $script:StubMeta)) { throw 'no metadata fixture' }
    return (Get-Content -Raw -LiteralPath $script:StubMeta | ConvertFrom-Json)
}
function global:Invoke-WebRequest {
    param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing)
    if ($script:StubMode -eq 'fail_download') { throw 'The remote server returned an error: (404) Not Found.' }
    $name = ($Uri -split '/')[-1]
    $src = Join-Path $script:StubAssetDir $name
    if (-not (Test-Path -LiteralPath $src)) { throw "no such fixture asset: $name" }
    if ($script:StubMode -eq 'partial') {
        [System.IO.File]::WriteAllBytes($OutFile, [Text.Encoding]::ASCII.GetBytes('partial'))
        throw 'The underlying connection was closed: An unexpected error occurred on a receive.'
    }
    Copy-Item -LiteralPath $src -Destination $OutFile -Force
}

try {
    # 1. remote latest: verify, install, clean up
    Start-Case 'remote latest verifies and installs'
    $zip = New-ZipFixture '2.11.0-beta.1'
    $script:StubMeta = Write-Metadata '2.11.0-beta.1'
    $script:StubAssetDir = $script:Case.Assets
    $script:StubMode = 'ok'
    $oldPath = $env:Path
    try {
        $env:Path = "$(Join-Path $script:Case.Prefix 'bin');$env:Path"
        Invoke-InProcessInstaller
    }
    finally { $env:Path = $oldPath }
    Assert-Ok 'installer exits 0'
    Assert-Contains 'checksum verified' 'verified niki-2.11.0-beta.1-windows-x86_64.zip'
    Assert-Contains 'prints PATH guidance' 'installed to'
    Assert-Version 'installed binary reports version' (Join-Path $script:Case.Prefix 'bin\niki.exe') '2.11.0-beta.1'
    Assert-TmpClean 'download temp dir removed'
    Assert-BinClean 'no staging leftover'

    # 2. pinned version with env NIKI_VERSION
    Start-Case 'pinned NIKI_VERSION selects that release'
    $zip = New-ZipFixture '2.10.0'
    $script:StubMeta = Write-Metadata '2.10.0'
    $script:StubAssetDir = $script:Case.Assets
    $script:StubMode = 'ok'
    Invoke-InProcessInstaller @{ NIKI_VERSION = '2.10.0' }
    Assert-Ok 'pinned install exits 0'
    Assert-Version 'pinned version installed' (Join-Path $script:Case.Prefix 'bin\niki.exe') '2.10.0'

    # 3. invalid pinned version
    Start-Case 'invalid NIKI_VERSION is refused'
    Invoke-InProcessInstaller @{ NIKI_VERSION = 'bad;version' }
    Assert-Fail 'invalid version refused'
    Assert-Absent 'nothing installed' (Join-Path $script:Case.Prefix 'bin\niki.exe')

    # 4. checksum mismatch leaves existing binary
    Start-Case 'checksum mismatch keeps existing binary'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $zip = New-ZipFixture '2.11.0-beta.1'
    $script:StubMeta = Write-Metadata '2.11.0-beta.1'
    $script:StubAssetDir = $script:Case.Assets
    Set-Content -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Value ("{0}  niki-2.11.0-beta.1-windows-x86_64.zip" -f ('0' * 64)) -Encoding Ascii
    $script:StubMode = 'ok'
    Invoke-InProcessInstaller
    Assert-Fail 'checksum mismatch refused'
    Assert-Contains 'mentions checksum mismatch' 'checksum mismatch'
    Assert-Version 'previous binary untouched' $existing '2.9.0'
    Assert-TmpClean 'temp cleaned after mismatch'
    Assert-BinClean 'no staging leftover after mismatch'

    # 5. release without SHA256SUMS
    Start-Case 'release without SHA256SUMS is refused'
    $zip = New-ZipFixture '2.11.0-beta.1'
    $meta = @{ tag_name = 'v2.11.0-beta.1'; assets = @(@{ name = 'niki-2.11.0-beta.1-windows-x86_64.zip'; browser_download_url = 'https://example.invalid/niki-2.11.0-beta.1-windows-x86_64.zip' }) }
    $script:StubMeta = Join-Path $script:Case.Assets 'meta-nosums.json'
    $meta | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $script:StubMeta -Encoding Utf8
    $script:StubAssetDir = $script:Case.Assets
    $script:StubMode = 'ok'
    Invoke-InProcessInstaller
    Assert-Fail 'release without sums refused'
    Assert-Contains 'explains refusal' 'publishes no SHA256SUMS'

    # 6. metadata failure
    Start-Case 'metadata failure is refused'
    $script:StubMode = 'fail_metadata'
    Invoke-InProcessInstaller
    Assert-Fail 'metadata failure refused'
    Assert-Contains 'names metadata URL' 'could not read release metadata'

    # 7. partial download keeps old binary and cleans temp
    Start-Case 'partial download keeps existing binary'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $zip = New-ZipFixture '2.11.0-beta.1'
    $script:StubMeta = Write-Metadata '2.11.0-beta.1'
    $script:StubAssetDir = $script:Case.Assets
    $script:StubMode = 'partial'
    Invoke-InProcessInstaller
    Assert-Fail 'partial download refused'
    Assert-Version 'previous binary untouched' $existing '2.9.0'
    Assert-TmpClean 'partial download temp cleaned'

    # 8. local archive with SHA256SUMS beside it (child process, parameter path)
    Start-Case 'local archive with SHA256SUMS installs'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Copy-Item -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip)
    Assert-Ok 'verified local archive installs'
    Assert-Version 'installed local archive binary' (Join-Path $script:Case.Prefix 'bin\niki.exe') '2.11.0-beta.1'
    Assert-TmpClean 'local extract temp cleaned'

    # 9. local archive without sidecar is refused by default
    Start-Case 'local archive without SHA256SUMS is refused'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip)
    Assert-Fail 'unverified local archive refused'
    Assert-Contains 'explains opt-in' 'AllowUnverifiedLocal'

    # 10. explicit -AllowUnverifiedLocal opt-in
    Start-Case 'local archive installs with AllowUnverifiedLocal'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip, '-AllowUnverifiedLocal')
    Assert-Ok 'opt-in local archive installs'
    Assert-Contains 'warns about unverified install' 'without a checksum'
    Assert-Version 'installed opted-in binary' (Join-Path $script:Case.Prefix 'bin\niki.exe') '2.11.0-beta.1'

    # 11. local archive mismatch refused
    Start-Case 'local archive checksum mismatch is refused'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Set-Content -LiteralPath (Join-Path $script:Case.Local 'SHA256SUMS') -Value ("{0}  niki-2.11.0-beta.1-windows-x86_64.zip" -f ('0' * 64)) -Encoding Ascii
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip)
    Assert-Fail 'local checksum mismatch refused'
    Assert-Version 'previous binary untouched' $existing '2.9.0'

    # 12. missing archive
    Start-Case 'missing archive is refused'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', (Join-Path $script:Case.Local 'missing.zip'))
    Assert-Fail 'missing archive refused'
    Assert-Contains 'names missing archive' 'archive does not exist'

    # 13. extracted sibling binary without sidecar refused
    Start-Case 'extracted sibling binary without SHA256SUMS is refused'
    $sibDir = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64'
    New-Item -ItemType Directory -Path $sibDir -Force | Out-Null
    Copy-Item -LiteralPath $Install -Destination $sibDir
    New-FakeExe (Join-Path $sibDir 'niki.exe') '2.11.0-beta.1'
    Invoke-ChildInstaller -ScriptPath (Join-Path $sibDir 'install.ps1') -Arguments @('-Prefix', $script:Case.Prefix)
    Assert-Fail 'unverified sibling binary refused'
    Assert-Contains 'explains opt-in' 'AllowUnverifiedLocal'

    # 14. extracted sibling binary with sidecar + version check
    Start-Case 'extracted sibling binary with SHA256SUMS installs'
    $sibDir = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64'
    New-Item -ItemType Directory -Path $sibDir -Force | Out-Null
    Copy-Item -LiteralPath $Install -Destination $sibDir
    New-FakeExe (Join-Path $sibDir 'niki.exe') '2.11.0-beta.1'
    Set-Content -LiteralPath (Join-Path $sibDir 'SHA256SUMS') -Value ("$(Get-Sha256 (Join-Path $sibDir 'niki.exe'))  niki.exe") -Encoding Ascii
    Invoke-ChildInstaller -ScriptPath (Join-Path $sibDir 'install.ps1') -Arguments @('-Prefix', $script:Case.Prefix)
    Assert-Ok 'verified sibling binary installs'
    Assert-Version 'installed sibling binary' (Join-Path $script:Case.Prefix 'bin\niki.exe') '2.11.0-beta.1'

    # 15. extracted sibling binary version mismatch refused
    Start-Case 'extracted sibling binary version mismatch is refused'
    $sibDir = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64'
    New-Item -ItemType Directory -Path $sibDir -Force | Out-Null
    Copy-Item -LiteralPath $Install -Destination $sibDir
    New-FakeExe (Join-Path $sibDir 'niki.exe') '9.9.9'
    Set-Content -LiteralPath (Join-Path $sibDir 'SHA256SUMS') -Value ("$(Get-Sha256 (Join-Path $sibDir 'niki.exe'))  niki.exe") -Encoding Ascii
    Invoke-ChildInstaller -ScriptPath (Join-Path $sibDir 'install.ps1') -Arguments @('-Prefix', $script:Case.Prefix)
    Assert-Fail 'version mismatch refused'
    Assert-Contains 'reports expected version' "expected '2.11.0-beta.1'"
    Assert-Absent 'nothing installed' (Join-Path $script:Case.Prefix 'bin\niki.exe')

    # 16. traversal zip refused before expansion
    Start-Case 'zip with parent traversal is refused'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $evil = Join-Path $script:Case.Local 'evil.zip'
    New-MaliciousZip -Path $evil -Kind 'traversal'
    Set-Content -LiteralPath (Join-Path $script:Case.Local 'SHA256SUMS') -Value ("$(Get-Sha256 $evil)  evil.zip") -Encoding Ascii
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $evil)
    Assert-Fail 'traversal zip refused'
    Assert-Contains 'names parent path problem' 'parent path'
    $escaped = Get-ChildItem -LiteralPath $script:Case.Tmp -Recurse -Filter 'escape.txt' -ErrorAction SilentlyContinue
    Assert-True 'escape file was not written' (@($escaped).Count -eq 0)
    Assert-Version 'previous binary untouched' $existing '2.9.0'
    Assert-TmpClean 'temp cleaned after rejected zip'

    # 17. absolute path zip refused
    Start-Case 'zip with absolute path is refused'
    $evil = Join-Path $script:Case.Local 'evil.zip'
    New-MaliciousZip -Path $evil -Kind 'absolute'
    Set-Content -LiteralPath (Join-Path $script:Case.Local 'SHA256SUMS') -Value ("$(Get-Sha256 $evil)  evil.zip") -Encoding Ascii
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $evil)
    Assert-Fail 'absolute path zip refused'
    Assert-Contains 'names absolute path problem' 'absolute path'

    # 18. symlink zip refused
    Start-Case 'zip with symlink entry is refused'
    $evil = Join-Path $script:Case.Local 'evil.zip'
    New-MaliciousZip -Path $evil -Kind 'symlink'
    Set-Content -LiteralPath (Join-Path $script:Case.Local 'SHA256SUMS') -Value ("$(Get-Sha256 $evil)  evil.zip") -Encoding Ascii
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $evil)
    Assert-Fail 'symlink zip refused'
    Assert-Contains 'names symlink problem' 'symbolic link'

    # 19. wrong candidate binary version refused
    Start-Case 'candidate binary with wrong version is not installed'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $zip = New-ZipFixture '2.11.0-beta.1' '9.9.9'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Copy-Item -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip)
    Assert-Fail 'wrong binary version refused'
    Assert-Contains 'reports expected version' "expected '2.11.0-beta.1'"
    Assert-Version 'previous binary untouched' $existing '2.9.0'
    Assert-BinClean 'no staging leftover'
    Assert-TmpClean 'temp cleaned'

    # 20. locked target executable: replacement fails, old binary intact
    Start-Case 'locked executable keeps previous binary'
    $existing = Join-Path $script:Case.Prefix 'bin\niki.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $existing) -Force | Out-Null
    New-FakeExe $existing '2.9.0'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Copy-Item -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    $lock = [System.IO.File]::Open($existing, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
    try {
        Invoke-ChildInstaller -Arguments @('-Prefix', $script:Case.Prefix, '-Archive', $localZip)
    }
    finally { $lock.Dispose() }
    Assert-Fail 'locked executable replacement refused'
    Assert-Contains 'explains locked executable' 'could not replace'
    Assert-Version 'previous binary untouched' $existing '2.9.0'
    Assert-BinClean 'no staging leftover after locked target'
    Assert-TmpClean 'temp cleaned after locked target'

    # 21. prefix path occupied by a file fails cleanly
    Start-Case 'unwritable prefix fails cleanly'
    $filePrefix = Join-Path $script:Case.Dir 'prefix-is-a-file'
    Set-Content -LiteralPath $filePrefix -Value 'not a directory' -Encoding Ascii
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Copy-Item -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $filePrefix, '-Archive', $localZip)
    Assert-Fail 'unwritable prefix refused'
    Assert-Contains 'reports directory creation failure' 'could not create'

    # 22. spaces and non-ASCII in path
    Start-Case 'paths with spaces and non-ASCII install'
    $unicodeDir = Join-Path $script:Case.Dir 'home dir ü'
    $prefix = Join-Path $unicodeDir 'prefix'
    $zip = New-ZipFixture '2.11.0-beta.1'
    Copy-Item -LiteralPath $zip -Destination $script:Case.Local
    Copy-Item -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') -Destination $script:Case.Local
    $localZip = Join-Path $script:Case.Local 'niki-2.11.0-beta.1-windows-x86_64.zip'
    Invoke-ChildInstaller -Arguments @('-Prefix', $prefix, '-Archive', $localZip)
    Assert-Ok 'unicode/space prefix install exits 0'
    Assert-Version 'installed binary in unicode path' (Join-Path $prefix 'bin\niki.exe') '2.11.0-beta.1'

    # 23. concurrent installs leave one complete executable
    Start-Case 'concurrent installs leave one complete executable'
    $zipA = New-ZipFixture '2.10.0'
    $zipB = New-ZipFixture '2.11.0-beta.1'
    $dirA = Join-Path $script:Case.Dir 'a'; $dirB = Join-Path $script:Case.Dir 'b'
    New-Item -ItemType Directory -Path $dirA, $dirB -Force | Out-Null
    Copy-Item -LiteralPath $zipA -Destination $dirA
    Copy-Item -LiteralPath $zipB -Destination $dirB
    $lineA = (Get-Content -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') | Where-Object { $_ -like '*2.10.0*' })
    $lineB = (Get-Content -LiteralPath (Join-Path $script:Case.Assets 'SHA256SUMS') | Where-Object { $_ -like '*2.11.0-beta.1*' })
    Set-Content -LiteralPath (Join-Path $dirA 'SHA256SUMS') -Value $lineA -Encoding Ascii
    Set-Content -LiteralPath (Join-Path $dirB 'SHA256SUMS') -Value $lineB -Encoding Ascii
    $oldTemp = $env:TEMP; $oldTmp = $env:TMP
    try {
        $env:TEMP = $script:Case.Tmp
        $env:TMP = $script:Case.Tmp
        $procA = Start-Process -FilePath $HostExe -ArgumentList @('-NoProfile', '-NonInteractive', '-File', $Install, '-Prefix', $script:Case.Prefix, '-Archive', (Join-Path $dirA 'niki-2.10.0-windows-x86_64.zip')) -PassThru -WindowStyle Hidden
        $procB = Start-Process -FilePath $HostExe -ArgumentList @('-NoProfile', '-NonInteractive', '-File', $Install, '-Prefix', $script:Case.Prefix, '-Archive', (Join-Path $dirB 'niki-2.11.0-beta.1-windows-x86_64.zip')) -PassThru -WindowStyle Hidden
        $procA.WaitForExit(); $procB.WaitForExit()
        $rcA = $procA.ExitCode; $rcB = $procB.ExitCode
    }
    finally { $env:TEMP = $oldTemp; $env:TMP = $oldTmp }
    Assert-True "both concurrent installs exited 0 ($rcA/$rcB)" ($rcA -eq 0 -and $rcB -eq 0)
    $eap = $ErrorActionPreference
    try { $ErrorActionPreference = 'Continue'; $got = (& (Join-Path $script:Case.Prefix 'bin\niki.exe') --version 2>&1 | Out-String).Trim() }
    finally { $ErrorActionPreference = $eap }
    Assert-True "final binary is complete ($got)" ($got -eq 'niki 2.10.0' -or $got -eq 'niki 2.11.0-beta.1')
    Assert-BinClean 'no staging leftovers after concurrent installs'
    Assert-TmpClean 'temp cleaned after concurrent installs'
}
finally {
    Remove-Item -Path Function:\Invoke-RestMethod -ErrorAction SilentlyContinue
    Remove-Item -Path Function:\Invoke-WebRequest -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $TmpRoot -Recurse -Force -ErrorAction SilentlyContinue
}

Say ''
Say "passed: $($script:Pass)  failed: $($script:Fail)"
if ($script:Fail -gt 0) { exit 1 }
exit 0
