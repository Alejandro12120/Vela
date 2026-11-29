# End-to-end verification test for install.ps1 (and scripts/sign-release.py when
# OpenSSL 3+ and Python 3 are available). Runs on Windows x86_64 in Windows
# PowerShell 5.1 and PowerShell 7.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-installer.ps1
#   pwsh -NoProfile -File scripts/test-installer.ps1

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Installer = Join-Path $RepoRoot 'install.ps1'
$PsExe = (Get-Process -Id $PID).Path
$Platform = 'windows-x86_64'
$Asset = 'vela-0.9.9-windows-x86_64.zip'
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Say([string]$Message) {
    Write-Host "==> $Message"
}

function Fail([string]$Message) {
    throw "FAIL: $Message"
}

function Format-NativeArgument([string]$Value) {
    if ($Value.Length -gt 0 -and -not [regex]::IsMatch($Value, '[\s"]')) { return $Value }
    $backslash = [char]92
    $builder = New-Object System.Text.StringBuilder
    [void]$builder.Append([char]34)
    $backslashes = 0
    foreach ($ch in $Value.ToCharArray()) {
        if ($ch -eq $backslash) {
            $backslashes++
        } elseif ($ch -eq [char]34) {
            [void]$builder.Append($backslash, 2 * $backslashes + 1)
            [void]$builder.Append([char]34)
            $backslashes = 0
        } else {
            if ($backslashes -gt 0) { [void]$builder.Append($backslash, $backslashes) }
            [void]$builder.Append($ch)
            $backslashes = 0
        }
    }
    if ($backslashes -gt 0) { [void]$builder.Append($backslash, 2 * $backslashes) }
    [void]$builder.Append([char]34)
    return $builder.ToString()
}

# Runs a native program with explicit argument quoting (identical on 5.1 and 7,
# including empty arguments) and a per-run environment. An empty value removes
# the variable for the child. Returns the exit code and combined output.
function Invoke-Exe([string]$FilePath, [string[]]$Arguments, [hashtable]$Environment = @{}) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.Arguments = (@($Arguments) | ForEach-Object { Format-NativeArgument $_ }) -join ' '
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = $script:Tmp
    foreach ($name in $Environment.Keys) {
        $value = [string]$Environment[$name]
        if ($value) {
            $psi.EnvironmentVariables[$name] = $value
        } elseif ($psi.EnvironmentVariables.ContainsKey($name)) {
            $psi.EnvironmentVariables.Remove($name)
        }
    }
    $process = [System.Diagnostics.Process]::Start($psi)
    $stderrTask = $process.StandardError.ReadToEndAsync()
    $stdout = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    $stderr = $stderrTask.Result
    return [pscustomobject]@{ ExitCode = $process.ExitCode; Output = ($stdout + $stderr) }
}

function Find-SshKeygen {
    foreach ($root in @((Join-Path $env:SystemRoot 'Sysnative'), (Join-Path $env:SystemRoot 'System32'))) {
        $candidate = Join-Path $root 'OpenSSH\ssh-keygen.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    $command = Get-Command ssh-keygen.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $command) { Fail 'ssh-keygen.exe was not found' }
    return $command.Source
}

function New-TestKey([string]$Path) {
    $result = Invoke-Exe $SshKeygen @('-q', '-t', 'ed25519', '-N', '', '-C', 'vela-test', '-f', $Path)
    if ($result.ExitCode -ne 0) { Fail "ssh-keygen could not create a key: $($result.Output)" }
    $fields = ([IO.File]::ReadAllText("$Path.pub")).Trim().Split(' ')
    return "$($fields[0]) $($fields[1])"
}

# `ssh-keygen -Y sign <file>` reads the file itself (no stdin re-encoding) and
# writes <file>.sig, so sign a private copy and move the result to <file>.sshsig.
function Sign-File([string]$Key, [string]$File) {
    $work = Join-Path $script:Tmp ('sign-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $work | Out-Null
    $copy = Join-Path $work (Split-Path -Leaf $File)
    Copy-Item -LiteralPath $File -Destination $copy
    $result = Invoke-Exe $SshKeygen @('-Y', 'sign', '-f', $Key, '-n', 'vela-release', $copy)
    if ($result.ExitCode -ne 0 -or -not (Test-Path -LiteralPath "$copy.sig")) {
        Fail "ssh-keygen -Y sign failed for ${File}: $($result.Output)"
    }
    Move-Item -LiteralPath "$copy.sig" -Destination "$File.sshsig" -Force
    Remove-Item -LiteralPath $work -Recurse -Force
}

function Write-Manifest([string]$Dir, [string]$Version, [string]$Tag, [string]$UrlSuffix = '') {
    $archive = Join-Path $Dir $Asset
    $digest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $archive).Length
    $json = @"
{
  "schema": 1,
  "version": "$Version",
  "tag": "$Tag",
  "published_at": "2026-11-25T00:00:00Z",
  "notes_url": "https://github.com/Alejandro12120/Vela/releases/tag/$Tag",
  "platforms": {
    "other-platform": {
      "asset": "other.tar.gz",
      "url": "https://github.com/Alejandro12120/Vela/releases/download/$Tag/other.tar.gz",
      "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
      "size": 1,
      "signature": "mock"
    },
    "$Platform": {
      "asset": "$Asset",
      "url": "https://github.com/Alejandro12120/Vela/releases/download/$Tag/$Asset$UrlSuffix",
      "sha256": "$digest",
      "size": $size,
      "signature": "mock"
    }
  }
}
"@
    [IO.File]::WriteAllText((Join-Path $Dir 'manifest.json'), $json.Replace("`r`n", "`n") + "`n", $Utf8NoBom)
}

function Copy-Dist([string]$Source, [string]$Destination) {
    New-Item -ItemType Directory -Path $Destination -Force | Out-Null
    Get-ChildItem -LiteralPath $Source -File | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $Destination $_.Name)
    }
}

function Add-Bytes([string]$File, [byte[]]$Bytes) {
    $stream = [IO.File]::Open($File, [IO.FileMode]::Append)
    try { $stream.Write($Bytes, 0, $Bytes.Length) } finally { $stream.Dispose() }
}

function Invoke-Installer([hashtable]$Environment, [string[]]$Arguments = @()) {
    $vars = @{
        VELA_VERSION          = ''
        VELA_PRERELEASE       = ''
        VELA_RELEASE_BASE_URL = ''
        VELA_RELEASES_API_URL = ''
        VELA_TEST_DOWNLOAD_ROOT = ''
        VELA_NO_SHORTCUT      = ''
        VELA_NO_MODIFY_PATH   = '1'
    }
    foreach ($name in $Environment.Keys) { $vars[$name] = $Environment[$name] }
    $argv = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $Installer) + @($Arguments)
    return Invoke-Exe $PsExe $argv $vars
}

function Invoke-InstallerPiped([hashtable]$Environment, [string]$Suffix = '') {
    $vars = @{ VELA_NO_MODIFY_PATH = '1' }
    foreach ($name in $Environment.Keys) { $vars[$name] = $Environment[$name] }
    $quoted = $Installer.Replace("'", "''")
    $command = "Get-Content -Raw -LiteralPath '$quoted' | Invoke-Expression$Suffix"
    return Invoke-Exe $PsExe @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', $command) $vars
}

function Assert-NothingInstalled([string]$Root, [string]$Label) {
    foreach ($sub in @('bin', 'start')) {
        $path = Join-Path $Root $sub
        if ((Test-Path -LiteralPath $path) -and @(Get-ChildItem -LiteralPath $path -Force -Recurse).Count -gt 0) {
            Fail "$Label left files behind in $path"
        }
    }
}

function Assert-Rejected($Result, [string]$Label, [string]$Expected = '') {
    if ($Result.ExitCode -eq 0) { Fail "$Label (installer exited 0)`n$($Result.Output)" }
    if ($Expected -and -not $Result.Output.Contains($Expected)) {
        Fail "$Label (missing '$Expected' in output)`n$($Result.Output)"
    }
}

function Test-Python([string]$Name) {
    $command = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $command) { return $null }
    try {
        $result = Invoke-Exe $command.Source @('-c', 'import sys; print(sys.version_info[0])')
    } catch {
        return $null
    }
    if ($result.ExitCode -eq 0 -and $result.Output.Trim() -eq '3') { return $command.Source }
    return $null
}

function Find-OpenSsl3 {
    $command = Get-Command openssl -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $command) { return $null }
    $result = Invoke-Exe $command.Source @('version')
    if ($result.ExitCode -eq 0 -and $result.Output -match '\AOpenSSL [34]\.') { return $command.Source }
    return $null
}

function Get-SignedPubkey([string]$Log) {
    foreach ($line in $Log.Split("`n")) {
        if ($line.StartsWith('Ed25519 public key (OpenSSH): ')) {
            return $line.Substring('Ed25519 public key (OpenSSH): '.Length).Trim()
        }
    }
    return ''
}

$script:Tmp = Join-Path ([IO.Path]::GetTempPath()) ('vela-installer-test-' + [Guid]::NewGuid().ToString('N'))
$exitCode = 0
$running = $null
try {
    Say 'Checking PowerShell syntax of install.ps1'
    $tokens = $null
    $parseErrors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($Installer, [ref]$tokens, [ref]$parseErrors)
    if (@($parseErrors).Count -gt 0) {
        Fail ("install.ps1 has syntax errors:`n" + ((@($parseErrors) | ForEach-Object { $_.ToString() }) -join "`n"))
    }

    New-Item -ItemType Directory -Path $script:Tmp | Out-Null
    $SshKeygen = Find-SshKeygen
    $MockDist = Join-Path $script:Tmp 'dist'
    $Stage = Join-Path $script:Tmp 'stage'
    $Package = Join-Path $Stage 'vela-0.9.9-windows-x86_64'
    New-Item -ItemType Directory -Path $MockDist, $Package -Force | Out-Null

    # A small system executable stands in for vela.exe so the installed copy can run.
    Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\PING.EXE') -Destination (Join-Path $Package 'vela.exe')
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination (Join-Path $Package 'LICENSE')
    Compress-Archive -Path $Package -DestinationPath (Join-Path $MockDist $Asset)

    $python = Test-Python 'python3'
    if (-not $python) { $python = Test-Python 'python' }
    $openssl = Find-OpenSsl3
    $OpenSshDist = Join-Path $script:Tmp 'dist-openssh'
    $UsedSignRelease = $false
    if ($python -and $openssl) {
        $UsedSignRelease = $true
        $signScript = Join-Path $RepoRoot 'scripts\sign-release.py'
        $signArgs = @('--repo', 'Alejandro12120/Vela', '--version', '0.9.9', '--tag', 'v0.9.9', '--platform', "$Platform=$Asset")

        Say 'Signing mock release via scripts/sign-release.py (OpenSSL PKCS#8 key)'
        $pem = Join-Path $script:Tmp 'priv.pem'
        $result = Invoke-Exe $openssl @('genpkey', '-algorithm', 'ED25519', '-out', $pem)
        if ($result.ExitCode -ne 0) { Fail "openssl genpkey failed: $($result.Output)" }
        $result = Invoke-Exe $python (@($signScript, '--dir', $MockDist) + $signArgs) @{ VELA_SIGNING_KEY = [IO.File]::ReadAllText($pem) }
        if ($result.ExitCode -ne 0) {
            Fail "sign-release.py failed: $($result.Output)"
        }
    }
    if ($UsedSignRelease) {
        $PubKey = Get-SignedPubkey $result.Output
        if (-not $PubKey) { Fail 'sign-release.py did not print OpenSSH public key' }

        Say 'Testing scripts/sign-release.py with OpenSSH Ed25519 private key'
        New-Item -ItemType Directory -Path $OpenSshDist | Out-Null
        Copy-Item -LiteralPath (Join-Path $MockDist $Asset) -Destination (Join-Path $OpenSshDist $Asset)
        $SignKey = Join-Path $script:Tmp 'id_ed25519'
        $SignPub = New-TestKey $SignKey
        $result = Invoke-Exe $python (@($signScript, '--dir', $OpenSshDist) + $signArgs) @{ VELA_SIGNING_KEY = [IO.File]::ReadAllText($SignKey) }
        if ($result.ExitCode -ne 0) { Fail "sign-release.py failed with an OpenSSH key: $($result.Output)" }
        $openSshPub = Get-SignedPubkey $result.Output
        if ($openSshPub -cne $SignPub) { Fail "OpenSSH key public mismatch: $openSshPub != $SignPub" }
    } else {
        Say 'Signing mock release via ssh-keygen -Y sign'
        $SignKey = Join-Path $script:Tmp 'test_key'
        $SignPub = New-TestKey $SignKey
        $PubKey = $SignPub
        Sign-File $SignKey (Join-Path $MockDist $Asset)
        Write-Manifest $MockDist '0.9.9' 'v0.9.9'
        Sign-File $SignKey (Join-Path $MockDist 'manifest.json')
    }
    $MockBase = ([Uri](Join-Path $MockDist '.')).AbsoluteUri.TrimEnd('/')

    # 1. Valid installation via `irm | iex` style piping, into a path with spaces.
    $Home1 = Join-Path $script:Tmp 'home with space'
    $BinDir = Join-Path $Home1 'bin with space'
    $StartDir = Join-Path $Home1 'start menu'
    $validEnv = @{
        VELA_INSTALL_DIR      = $BinDir
        VELA_START_MENU_DIR   = $StartDir
        VELA_RELEASE_BASE_URL = $MockBase
        VELA_SIGNING_PUBKEY   = $PubKey
    }
    Say 'Testing valid install (piped to Invoke-Expression)'
    $result = Invoke-InstallerPiped $validEnv
    if (-not $result.Output.Contains('Vela 0.9.9 installed')) { Fail "Piped install did not report success:`n$($result.Output)" }
    $installedExe = Join-Path $BinDir 'vela.exe'
    if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf)) { Fail 'vela.exe missing' }
    $run = Invoke-Exe $installedExe @('-n', '1', '127.0.0.1')
    if ($run.ExitCode -ne 0) { Fail "Installed vela.exe did not run (exit $($run.ExitCode))" }
    if (-not (Test-Path -LiteralPath (Join-Path $BinDir 'LICENSE') -PathType Leaf)) { Fail 'LICENSE missing' }
    $link = Join-Path $StartDir 'Vela.lnk'
    if (-not (Test-Path -LiteralPath $link -PathType Leaf)) { Fail 'Vela.lnk missing' }
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($link)
    if ($shortcut.TargetPath -ne $installedExe) { Fail "Vela.lnk points to '$($shortcut.TargetPath)'" }
    if ($shortcut.WorkingDirectory -ne $BinDir) { Fail "Vela.lnk working directory is '$($shortcut.WorkingDirectory)'" }
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)

    Say 'Testing update over an existing install while vela.exe is running (script file, local path base)'
    $running = Start-Process -FilePath $installedExe -ArgumentList '-n 30 127.0.0.1' -WindowStyle Hidden -PassThru
    Start-Sleep -Milliseconds 300
    $updateEnv = $validEnv.Clone()
    $updateEnv['VELA_RELEASE_BASE_URL'] = $MockDist
    $result = Invoke-Installer $updateEnv @('-Version', '0.9.9')
    if ($result.ExitCode -ne 0 -or -not $result.Output.Contains('Vela 0.9.9 installed')) {
        Fail "Update install failed:`n$($result.Output)"
    }
    if (-not (Test-Path -LiteralPath "$installedExe.old")) { Fail 'The running vela.exe was not moved aside to vela.exe.old' }
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    $running.WaitForExit()
    $running = $null
    $run = Invoke-Exe $installedExe @('-n', '1', '127.0.0.1')
    if ($run.ExitCode -ne 0) { Fail 'Updated vela.exe did not run' }
    $result = Invoke-Installer $validEnv
    if ($result.ExitCode -ne 0) { Fail "Second update failed:`n$($result.Output)" }
    if (Test-Path -LiteralPath "$installedExe.old") { Fail 'Stale vela.exe.old was not removed' }
    if (Test-Path -LiteralPath "$installedExe.new") { Fail 'Staged vela.exe.new was left behind' }

    $BadHome = Join-Path $script:Tmp 'bad home'
    $badEnv = @{
        VELA_INSTALL_DIR    = (Join-Path $BadHome 'bin')
        VELA_START_MENU_DIR = (Join-Path $BadHome 'start')
        VELA_SIGNING_PUBKEY = $PubKey
    }

    # 2. Wrong public key must fail closed.
    Say 'Testing rejection with wrong public key'
    $WrongPub = New-TestKey (Join-Path $script:Tmp 'other_key')
    $envWrong = $badEnv.Clone()
    $envWrong['VELA_SIGNING_PUBKEY'] = $WrongPub
    $envWrong['VELA_RELEASE_BASE_URL'] = $MockBase
    Assert-Rejected (Invoke-Installer $envWrong) 'Installer accepted manifest signed by a different key!' 'signature verification failed for manifest.json'
    Assert-NothingInstalled $BadHome 'Failed key check'

    Say 'Testing that a failed piped install does not close the calling shell'
    $result = Invoke-InstallerPiped $envWrong "; 'shell-still-alive'"
    if (-not $result.Output.Contains('Error: Ed25519 signature verification failed')) { Fail "Piped failure did not print an error:`n$($result.Output)" }
    if (-not $result.Output.Contains('shell-still-alive')) { Fail "Piped failure closed the calling shell:`n$($result.Output)" }
    Assert-NothingInstalled $BadHome 'Failed piped key check'

    # 3. Tampered manifest must fail closed.
    Say 'Testing rejection of tampered manifest.json'
    $tamperManifest = Join-Path $script:Tmp 'tamper-manifest'
    Copy-Dist $MockDist $tamperManifest
    Add-Bytes (Join-Path $tamperManifest 'manifest.json') ([byte[]](0x20, 0x0A))
    $envTamper = $badEnv.Clone()
    $envTamper['VELA_RELEASE_BASE_URL'] = $tamperManifest
    Assert-Rejected (Invoke-Installer $envTamper) 'Installer accepted tampered manifest.json!' 'signature verification failed for manifest.json'
    Assert-NothingInstalled $BadHome 'Tampered manifest'

    # 4. Tampered archive must fail closed.
    Say 'Testing rejection of tampered archive'
    $tamperArchive = Join-Path $script:Tmp 'tamper-archive'
    Copy-Dist $MockDist $tamperArchive
    Add-Bytes (Join-Path $tamperArchive $Asset) ([byte[]](0x78))
    $envTamper['VELA_RELEASE_BASE_URL'] = $tamperArchive
    Assert-Rejected (Invoke-Installer $envTamper) 'Installer accepted tampered archive!' "signature verification failed for $Asset"
    Assert-NothingInstalled $BadHome 'Tampered archive'

    # 5. A correctly signed archive with a path-traversal entry must be refused.
    Say 'Testing rejection of signed archive with unsafe entry names'
    $evilDist = Join-Path $script:Tmp 'dist-evil'
    New-Item -ItemType Directory -Path $evilDist | Out-Null
    try { Add-Type -AssemblyName System.IO.Compression } catch { }
    try { Add-Type -AssemblyName System.IO.Compression.FileSystem } catch { }
    $zipStream = [IO.File]::Open((Join-Path $evilDist $Asset), [IO.FileMode]::CreateNew)
    $zip = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Create)
    foreach ($entryName in @('vela-0.9.9-windows-x86_64/vela.exe', '../evil.txt')) {
        $writer = New-Object System.IO.StreamWriter($zip.CreateEntry($entryName).Open())
        $writer.Write('mock')
        $writer.Dispose()
    }
    $zip.Dispose()
    $zipStream.Dispose()
    Sign-File $SignKey (Join-Path $evilDist $Asset)
    Write-Manifest $evilDist '0.9.9' 'v0.9.9'
    Sign-File $SignKey (Join-Path $evilDist 'manifest.json')
    $envEvil = $badEnv.Clone()
    $envEvil['VELA_RELEASE_BASE_URL'] = $evilDist
    $envEvil['VELA_SIGNING_PUBKEY'] = $SignPub
    Assert-Rejected (Invoke-Installer $envEvil) 'Installer accepted an archive with ../ entries!' 'Unsafe path in archive'
    Assert-NothingInstalled $BadHome 'Unsafe archive'
    if (Test-Path -LiteralPath (Join-Path ([IO.Path]::GetTempPath()) 'evil.txt')) { Fail 'Unsafe archive entry escaped the extract directory' }

    # 6. Embedded public key matches packaging/vela-release.pub.
    Say 'Verifying embedded public key matches packaging/vela-release.pub'
    $expectedPub = ([IO.File]::ReadAllText((Join-Path $RepoRoot 'packaging\vela-release.pub'))).Replace("`r", '').Replace("`n", '')
    $installerText = [IO.File]::ReadAllText($Installer)
    if (-not $installerText.Contains("`$VelaDefaultPubkey = '$expectedPub'")) {
        Fail 'install.ps1 embedded public key does not match packaging/vela-release.pub'
    }
    if (-not ([IO.File]::ReadAllText((Join-Path $RepoRoot 'install.sh'))).Contains("VELA_DEFAULT_PUBKEY=`"$expectedPub`"")) {
        Fail 'install.sh embedded public key does not match packaging/vela-release.pub'
    }

    # 7. Prerelease discovery, numeric RC ordering and explicit version precedence,
    # using the installer's test hooks instead of the network.
    Say 'Testing prerelease discovery, numeric RC ordering and explicit version precedence'
    $rcTag = 'v0.10.0-rc.10'
    $rcDist = Join-Path $script:Tmp 'dist-rc'
    if ($UsedSignRelease) { Copy-Dist $OpenSshDist $rcDist } else { Copy-Dist $MockDist $rcDist }
    Write-Manifest $rcDist $rcTag.Substring(1) $rcTag
    Sign-File $SignKey (Join-Path $rcDist 'manifest.json')

    $releases = @(
        @{ tag_name = 'v0.10.0-rc.2'; draft = $false; assets = @(@{ name = 'manifest.json' }, @{ name = 'manifest.json.sshsig' }) },
        @{ tag_name = 'v9.0.0'; draft = $true; assets = @(@{ name = 'manifest.json' }, @{ name = 'manifest.json.sshsig' }) },
        @{ tag_name = 'v8.0.0'; draft = $false; assets = @(@{ name = 'manifest.json' }) },
        @{ tag_name = 'v7.0.0-rc.01'; draft = $false; assets = @(@{ name = 'manifest.json' }, @{ name = 'manifest.json.sshsig' }) },
        @{ tag_name = $rcTag; draft = $false; assets = @(@{ name = 'manifest.json' }, @{ name = 'manifest.json.sshsig' }) },
        @{ tag_name = 'v0.9.9'; draft = $false; assets = @(@{ name = 'manifest.json' }, @{ name = 'manifest.json.sshsig' }) }
    )
    $releasesFile = Join-Path $script:Tmp 'releases.json'
    [IO.File]::WriteAllText($releasesFile, (ConvertTo-Json -InputObject $releases -Depth 5), $Utf8NoBom)

    $script:MockCounter = 0
    function Invoke-MockInstall([string]$Tag, [string]$Payload, [string]$Key, [string[]]$Arguments = @(), [hashtable]$Extra = @{}) {
        $script:MockCounter++
        $root = Join-Path $script:Tmp "mock-download-$($script:MockCounter)"
        Copy-Dist $Payload (Join-Path $root $Tag)
        $api = $releasesFile
        # Like the shell test's mock curl: explicit v0.9.9 runs must not query the API.
        if ($Tag -eq 'v0.9.9') { $api = Join-Path $script:Tmp 'no-such-releases.json' }
        $envMock = @{
            VELA_RELEASES_API_URL   = $api
            VELA_TEST_DOWNLOAD_ROOT = $root
            VELA_SIGNING_PUBKEY     = $Key
            VELA_INSTALL_DIR        = (Join-Path $script:Tmp 'rc-bin')
            VELA_START_MENU_DIR     = (Join-Path $script:Tmp 'rc-start')
        }
        foreach ($name in $Extra.Keys) { $envMock[$name] = $Extra[$name] }
        return Invoke-Installer $envMock $Arguments
    }

    $result = Invoke-MockInstall $rcTag $rcDist $SignPub @('-Prerelease')
    if ($result.ExitCode -ne 0 -or -not $result.Output.Contains("Vela $($rcTag.Substring(1)) installed")) {
        Fail "The prerelease flag did not install the highest signed RC.`n$($result.Output)"
    }
    $result = Invoke-MockInstall $rcTag $rcDist $SignPub @() @{ VELA_PRERELEASE = '1' }
    if ($result.ExitCode -ne 0 -or -not $result.Output.Contains("Vela $($rcTag.Substring(1)) installed")) {
        Fail "VELA_PRERELEASE did not select the highest signed RC.`n$($result.Output)"
    }
    Assert-Rejected (Invoke-MockInstall $rcTag $rcDist $WrongPub @('--prerelease')) 'Prerelease mode accepted a manifest signed by a different key.'

    foreach ($version in @('../v0.9.9', 'v0.9.9?query', 'v0.9.9#fragment', 'v0.9.9{a,b}', 'v0.9.9 [1]', 'v0.9.9\..\x')) {
        Assert-Rejected (Invoke-MockInstall $rcTag $rcDist $SignPub @('-Version', $version)) "Installer accepted an unsafe version ($version)." 'Invalid release version'
        Assert-Rejected (Invoke-MockInstall $rcTag $rcDist $SignPub @() @{ VELA_VERSION = $version }) "Installer accepted an unsafe VELA_VERSION ($version)." 'Invalid release version'
    }

    Assert-Rejected (Invoke-MockInstall 'v0.9.9' $rcDist $SignPub @('-Version', '0.9.9')) `
        'Installer accepted a signed manifest for a different explicit version.' 'do not match the selected release'

    $badUrlDist = Join-Path $script:Tmp 'dist-bad-url'
    Copy-Dist $rcDist $badUrlDist
    Write-Manifest $badUrlDist $rcTag.Substring(1) $rcTag '#fragment'
    Sign-File $SignKey (Join-Path $badUrlDist 'manifest.json')
    Assert-Rejected (Invoke-MockInstall $rcTag $badUrlDist $SignPub @('-Version', $rcTag)) `
        'Installer accepted an unsafe signed asset URL.' 'Unexpected download URL in manifest.json'

    $result = Invoke-MockInstall 'v0.9.9' $MockDist $PubKey @('-Prerelease', '-Version', '0.9.9')
    if ($result.ExitCode -ne 0 -or -not $result.Output.Contains('Vela 0.9.9 installed')) {
        Fail "An explicit version did not take precedence.`n$($result.Output)"
    }
    $result = Invoke-MockInstall 'v0.9.9' $MockDist $PubKey @() @{ VELA_PRERELEASE = '1'; VELA_VERSION = 'v0.9.9' }
    if ($result.ExitCode -ne 0 -or -not $result.Output.Contains('Vela 0.9.9 installed')) {
        Fail "VELA_VERSION did not take precedence over VELA_PRERELEASE.`n$($result.Output)"
    }

    Say 'All installer checks passed!'
} catch {
    $message = $_.Exception.Message
    if (-not $message.StartsWith('FAIL: ')) { $message = "FAIL: $message ($($_.InvocationInfo.PositionMessage))" }
    $host.UI.WriteErrorLine($message)
    $exitCode = 1
} finally {
    if ($null -ne $running) { $running | Stop-Process -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $script:Tmp) {
        Remove-Item -LiteralPath $script:Tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
exit $exitCode
