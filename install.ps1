# Vela installer for Windows (x86_64).
#
# Usage (PowerShell):
#   irm https://raw.githubusercontent.com/Alejandro12120/Vela/main/install.ps1 | iex
#   .\install.ps1 [-Version <tag>] [-Prerelease]
#
# Works in Windows PowerShell 5.1 and PowerShell 7. `irm | iex` cannot pass
# parameters, so every option can also be set through environment variables:
#   VELA_VERSION            Install a specific release tag (e.g. v0.1.0). Defaults to latest stable.
#   VELA_PRERELEASE=1       Include prereleases when choosing the latest version.
#   VELA_INSTALL_DIR        Install directory (default: %LOCALAPPDATA%\Programs\Vela).
#   VELA_START_MENU_DIR     Start menu folder for Vela.lnk (default: the user's Start menu Programs folder).
#   VELA_NO_MODIFY_PATH=1   Do not add the install directory to the user PATH.
#   VELA_NO_SHORTCUT=1      Do not create the Start menu shortcut.
#   VELA_RELEASE_BASE_URL   Override release download base URL (mirror, file:// URL or local folder).
#   VELA_SIGNING_PUBKEY     Override embedded Ed25519 OpenSSH public key.
#
# Test-only hooks (used by scripts/test-installer.ps1; signatures are still verified):
#   VELA_RELEASES_API_URL   Replace the GitHub releases API URL (file:// URL or local path allowed).
#   VELA_TEST_DOWNLOAD_ROOT Serve https://github.com/Alejandro12120/Vela/releases/download/<tag>/<file>
#                           from <root>\<tag>\<file> instead of the network.
#
# Every download is verified against the embedded key (manifest.json signature,
# archive signature and SHA-256) before anything is written outside a private
# temporary directory.

& {
    param([object[]]$Argv)

    Set-StrictMode -Version Latest
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $VelaRepo = 'Alejandro12120/Vela'
    $VelaSignerIdentity = 'vela@release'
    $VelaSignerNamespace = 'vela-release'
    $VelaDefaultPubkey = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAgeCkjVNnR0gfJF3QeavTEs2HlrvT0cWrBrU3oc3dko'
    $VelaPlatform = 'windows-x86_64'
    $GitHubDownloadPrefix = "https://github.com/$VelaRepo/releases/download/"

    function Write-Step([string]$Message) {
        Write-Host "==> $Message"
    }

    function Write-Warn([string]$Message) {
        $host.UI.WriteWarningLine($Message)
    }

    function Get-EnvValue([string]$Name) {
        $value = [Environment]::GetEnvironmentVariable($Name)
        if ($null -eq $value) { return '' }
        return $value
    }

    function Show-Usage {
        Write-Host @'
Vela installer

Usage:
  irm https://raw.githubusercontent.com/Alejandro12120/Vela/main/install.ps1 | iex
  .\install.ps1 [-Version <tag>] [-Prerelease]

Options:
  -Version <tag>  Install a specific release version or tag (e.g. 0.1.0 or v0.1.0)
  -Prerelease     Include prereleases when choosing the latest version
  -Help           Show this help message
'@
    }

    function Test-ReleaseComponent([string]$Value) {
        if ([string]::IsNullOrEmpty($Value) -or $Value -eq '.' -or $Value.Contains('..')) {
            return $false
        }
        return [regex]::IsMatch($Value, '\A[A-Za-z0-9._+-]+\z', [Text.RegularExpressions.RegexOptions]::CultureInvariant)
    }

    function Assert-AssetName([string]$Name) {
        if ([string]::IsNullOrEmpty($Name) -or $Name.Contains('/') -or $Name.Contains('\') -or $Name.Contains('..')) {
            throw "Invalid archive name in manifest: '$Name'"
        }
        if (-not [regex]::IsMatch($Name, '\A[A-Za-z0-9._+-]+\z', [Text.RegularExpressions.RegexOptions]::CultureInvariant)) {
            throw "Unexpected characters in archive name: '$Name'"
        }
    }

    function Assert-Sha256([string]$Digest) {
        if (-not [regex]::IsMatch($Digest, '\A[0-9a-f]*\z', [Text.RegularExpressions.RegexOptions]::CultureInvariant)) {
            throw "Invalid SHA-256 digest in manifest: '$Digest'"
        }
        if ($Digest.Length -ne 64) {
            throw "Invalid SHA-256 digest length in manifest: '$Digest'"
        }
    }

    function Get-JsonProperty($Object, [string]$Name) {
        if ($null -eq $Object -or -not ($Object -is [System.Management.Automation.PSCustomObject])) {
            return $null
        }
        $property = $Object.PSObject.Properties[$Name]
        if ($null -eq $property) { return $null }
        return $property.Value
    }

    function Get-JsonString($Object, [string]$Name) {
        $value = Get-JsonProperty $Object $Name
        if ($value -is [string]) { return $value }
        return ''
    }

    # SemVer ordering identical to install.sh: numeric prerelease identifiers
    # compare numerically, leading zeros are rejected, releases sort above
    # prereleases of the same core version.
    function Get-VersionKey([string]$Tag) {
        $pattern = '\Av?(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\z'
        $match = [regex]::Match($Tag, $pattern, [Text.RegularExpressions.RegexOptions]::CultureInvariant)
        if (-not $match.Success) { return $null }
        $pre = @()
        if ($match.Groups[4].Success) {
            foreach ($part in $match.Groups[4].Value.Split('.')) {
                if ($part -match '\A[0-9]+\z') {
                    if ($part.Length -gt 1 -and $part.StartsWith('0')) { return $null }
                    $pre += , @($true, [System.Numerics.BigInteger]::Parse($part), $part)
                } else {
                    $pre += , @($false, [System.Numerics.BigInteger]::Zero, $part)
                }
            }
        }
        return [pscustomobject]@{
            Core      = @(
                [System.Numerics.BigInteger]::Parse($match.Groups[1].Value),
                [System.Numerics.BigInteger]::Parse($match.Groups[2].Value),
                [System.Numerics.BigInteger]::Parse($match.Groups[3].Value)
            )
            IsRelease = ($pre.Count -eq 0)
            Pre       = $pre
        }
    }

    function Compare-VersionKey($A, $B) {
        for ($i = 0; $i -lt 3; $i++) {
            $c = $A.Core[$i].CompareTo($B.Core[$i])
            if ($c -ne 0) { return [Math]::Sign($c) }
        }
        if ($A.IsRelease -ne $B.IsRelease) {
            if ($A.IsRelease) { return 1 } else { return -1 }
        }
        $count = [Math]::Min($A.Pre.Count, $B.Pre.Count)
        for ($i = 0; $i -lt $count; $i++) {
            $x = $A.Pre[$i]
            $y = $B.Pre[$i]
            if ($x[0] -and -not $y[0]) { return -1 }
            if ($y[0] -and -not $x[0]) { return 1 }
            if ($x[0]) {
                $c = $x[1].CompareTo($y[1])
            } else {
                $c = [string]::CompareOrdinal($x[2], $y[2])
            }
            if ($c -ne 0) { return [Math]::Sign($c) }
        }
        return [Math]::Sign($A.Pre.Count - $B.Pre.Count)
    }

    function Select-ReleaseTag([string]$ReleasesJson) {
        $releases = ConvertFrom-Json -InputObject $ReleasesJson
        $bestTag = $null
        $bestKey = $null
        foreach ($release in $releases) {
            if (-not ($release -is [System.Management.Automation.PSCustomObject])) { continue }
            if (Get-JsonProperty $release 'draft') { continue }
            $names = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
            foreach ($asset in @(Get-JsonProperty $release 'assets')) {
                $name = Get-JsonString $asset 'name'
                if ($name) { [void]$names.Add($name) }
            }
            if (-not ($names.Contains('manifest.json') -and $names.Contains('manifest.json.sshsig'))) { continue }
            $tag = Get-JsonString $release 'tag_name'
            $key = Get-VersionKey $tag
            if ($null -eq $key) { continue }
            if ($null -eq $bestKey -or (Compare-VersionKey $key $bestKey) -gt 0) {
                $bestKey = $key
                $bestTag = $tag
            }
        }
        if ($null -eq $bestTag) {
            throw 'No published Vela release has a signed manifest.'
        }
        return $bestTag
    }

    function Find-SystemTool([string]$RelativePath, [string]$CommandName) {
        $roots = @()
        if ($env:SystemRoot) {
            # Sysnative reaches the 64-bit System32 from a 32-bit PowerShell.
            $roots += (Join-Path $env:SystemRoot 'Sysnative')
            $roots += (Join-Path $env:SystemRoot 'System32')
        }
        foreach ($root in $roots) {
            $candidate = Join-Path $root $RelativePath
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
        $command = Get-Command $CommandName -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $command) { return $command.Source }
        return $null
    }

    function Format-NativeArgument([string]$Value) {
        if ($Value.Length -gt 0 -and -not [regex]::IsMatch($Value, '[\s"]')) { return $Value }
        $builder = New-Object System.Text.StringBuilder
        [void]$builder.Append('"')
        $backslash = [char]92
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
        [void]$builder.Append('"')
        return $builder.ToString()
    }

    # Runs a native tool with stdin connected directly to a file handle
    # (Start-Process -RedirectStandardInput passes the opened file as the
    # child's stdin), so the bytes reach the tool unchanged.
    function Invoke-NativeWithStdin([string]$FilePath, [string[]]$Arguments, [string]$StdinFile, [string]$WorkDir) {
        $id = [Guid]::NewGuid().ToString('N')
        $stdoutFile = Join-Path $WorkDir "stdout-$id.txt"
        $stderrFile = Join-Path $WorkDir "stderr-$id.txt"
        $argumentLine = ($Arguments | ForEach-Object { Format-NativeArgument $_ }) -join ' '
        try {
            $process = Start-Process -FilePath $FilePath -ArgumentList $argumentLine -NoNewWindow -Wait -PassThru `
                -RedirectStandardInput $StdinFile -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile
            $stderr = ''
            if (Test-Path -LiteralPath $stderrFile) {
                $stderr = [IO.File]::ReadAllText($stderrFile)
            }
            return [pscustomobject]@{ ExitCode = $process.ExitCode; StdErr = $stderr }
        } finally {
            Remove-Item -LiteralPath $stdoutFile, $stderrFile -Force -ErrorAction SilentlyContinue
        }
    }

    function Test-SshSignature([string]$SshKeygen, [string]$File, [string]$Signature, [string]$AllowedSigners, [string]$Label, [string]$WorkDir) {
        $result = Invoke-NativeWithStdin $SshKeygen @(
            '-Y', 'verify',
            '-f', $AllowedSigners,
            '-I', $VelaSignerIdentity,
            '-n', $VelaSignerNamespace,
            '-s', $Signature
        ) $File $WorkDir
        if ($result.ExitCode -ne 0) {
            $hint = ''
            if ($result.StdErr -match 'unknown option|illegal option|usage:') {
                $hint = ' Your ssh-keygen does not support signature verification (-Y verify); update the Windows OpenSSH Client.'
            }
            throw "Ed25519 signature verification failed for $Label. Installation aborted.$hint"
        }
    }

    function Get-LocalPathFromUrl([string]$Url) {
        if ($Url -match '\A[Ff][Ii][Ll][Ee]:') {
            return ([Uri]$Url).LocalPath
        }
        if ($Url -match '\A[A-Za-z][A-Za-z0-9+.-]*://') {
            return $null
        }
        return $Url
    }

    function Copy-LocalFile([string]$Source, [string]$Destination, [string]$Url) {
        if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) {
            throw "Failed to download $Url"
        }
        try {
            Copy-Item -LiteralPath $Source -Destination $Destination -Force
        } catch {
            throw "Failed to download $Url"
        }
    }

    function Invoke-Curl([string[]]$CurlArgs, [string]$Url) {
        $curl = Find-SystemTool 'curl.exe' 'curl.exe'
        if (-not $curl) { throw "Required tool 'curl.exe' was not found." }
        & $curl @CurlArgs
        if ($LASTEXITCODE -ne 0) { throw "Failed to download $Url" }
    }

    function Get-Download([string]$Url, [string]$Destination, [bool]$Strict) {
        $testRoot = Get-EnvValue 'VELA_TEST_DOWNLOAD_ROOT'
        if ($testRoot -and $Url.StartsWith($GitHubDownloadPrefix, [StringComparison]::Ordinal)) {
            $parts = $Url.Substring($GitHubDownloadPrefix.Length).Split('/')
            if ($parts.Count -ne 2 -or -not (Test-ReleaseComponent $parts[0]) -or -not (Test-ReleaseComponent $parts[1])) {
                throw "Failed to download $Url"
            }
            Copy-LocalFile (Join-Path (Join-Path $testRoot $parts[0]) $parts[1]) $Destination $Url
            return
        }
        if ($Strict) {
            if (-not $Url.StartsWith('https://', [StringComparison]::Ordinal)) {
                throw "Refusing to download a non-HTTPS URL: $Url"
            }
            Invoke-Curl @('-q', '--globoff', '-fsSL', '--proto', '=https', '--proto-redir', '=https', '--tlsv1.2',
                '--retry', '3', '--retry-delay', '1', '-o', $Destination, '--', $Url) $Url
            return
        }
        $local = Get-LocalPathFromUrl $Url
        if ($null -ne $local) {
            Copy-LocalFile $local $Destination $Url
        } else {
            Invoke-Curl @('-q', '--globoff', '-fsSL', '--retry', '3', '--retry-delay', '1', '-o', $Destination, '--', $Url) $Url
        }
    }

    function Join-ReleaseUrl([string]$Base, [string]$Name) {
        $local = Get-LocalPathFromUrl $Base
        if ($null -ne $local -and -not ($Base -match '\A[Ff][Ii][Ll][Ee]:')) {
            return (Join-Path $Base $Name)
        }
        return "$Base/$Name"
    }

    function Get-LatestReleaseTag([string]$Destination) {
        $apiUrl = Get-EnvValue 'VELA_RELEASES_API_URL'
        if ($apiUrl) {
            Get-Download $apiUrl $Destination $false
        } else {
            $apiUrl = "https://api.github.com/repos/$VelaRepo/releases?per_page=20"
            try {
                Invoke-Curl @('-q', '--globoff', '-fsSL', '--proto', '=https', '--proto-redir', '=https', '--tlsv1.2',
                    '--retry', '3', '--retry-delay', '1', '--max-time', '60', '--max-filesize', '4194304',
                    '--header', 'Accept: application/vnd.github+json', '--user-agent', 'Vela installer',
                    '-o', $Destination, $apiUrl) $apiUrl
            } catch {
                throw 'Failed to fetch the GitHub release list.'
            }
        }
        if ((Get-Item -LiteralPath $Destination).Length -gt 4194304) {
            throw 'The GitHub release list is too large.'
        }
        $json = [IO.File]::ReadAllText($Destination, (New-Object System.Text.UTF8Encoding($false)))
        return (Select-ReleaseTag $json)
    }

    function Assert-SafeEntryName([string]$Name) {
        $normalized = $Name.Replace('\', '/')
        if ($normalized.Length -eq 0 -or $normalized.StartsWith('/') -or $normalized.Contains(':') -or
            [regex]::IsMatch($normalized, '[\x00-\x1f<>"|?*]')) {
            throw "Unsafe path in archive: '$Name'"
        }
        $segments = $normalized.Split('/')
        $last = $segments.Count - 1
        if ($segments[$last] -eq '') { $last-- }
        for ($i = 0; $i -le $last; $i++) {
            $segment = $segments[$i]
            if ($segment -eq '' -or $segment -eq '.' -or $segment -eq '..' -or $segment.EndsWith('.') -or $segment.EndsWith(' ')) {
                throw "Unsafe path in archive: '$Name'"
            }
            $stem = $segment.Split('.')[0]
            if ($stem -match '\A(?i:CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])\z') {
                throw "Unsafe path in archive: '$Name'"
            }
        }
        return ($segments[0..$last] -join '\')
    }

    function Expand-VerifiedZip([string]$Archive, [string]$Destination) {
        try { Add-Type -AssemblyName System.IO.Compression } catch { }
        try { Add-Type -AssemblyName System.IO.Compression.FileSystem } catch { }
        New-Item -ItemType Directory -Path $Destination -Force | Out-Null
        $root = [IO.Path]::GetFullPath($Destination).TrimEnd('\') + '\'
        $zip = [System.IO.Compression.ZipFile]::OpenRead($Archive)
        try {
            $plan = @()
            [long]$total = 0
            foreach ($entry in $zip.Entries) {
                $relative = Assert-SafeEntryName $entry.FullName
                $target = [IO.Path]::GetFullPath((Join-Path $root $relative))
                if (-not $target.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
                    throw "Unsafe path in archive: '$($entry.FullName)'"
                }
                $isDir = $entry.FullName.EndsWith('/') -or $entry.FullName.EndsWith('\')
                $total += $entry.Length
                if ($total -gt 1073741824) { throw 'Archive is too large.' }
                $plan += , @($entry, $target, $isDir)
            }
            foreach ($item in $plan) {
                $entry = $item[0]
                $target = $item[1]
                if ($item[2]) {
                    New-Item -ItemType Directory -Path $target -Force | Out-Null
                    continue
                }
                New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($target)) -Force | Out-Null
                $source = $entry.Open()
                try {
                    $output = New-Object System.IO.FileStream($target, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
                    try { $source.CopyTo($output) } finally { $output.Dispose() }
                } finally {
                    $source.Dispose()
                }
            }
        } finally {
            $zip.Dispose()
        }
    }

    function Find-PackageDir([string]$ExtractDir) {
        if (Test-Path -LiteralPath (Join-Path $ExtractDir 'vela.exe') -PathType Leaf) {
            return $ExtractDir
        }
        $candidates = @(Get-ChildItem -LiteralPath $ExtractDir -Directory -Filter 'vela-*' |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'vela.exe') -PathType Leaf })
        if ($candidates.Count -ne 1) {
            throw "Archive did not contain the 'vela.exe' binary."
        }
        return $candidates[0].FullName
    }

    function Get-NormalizedDir([string]$Path) {
        return [Environment]::ExpandEnvironmentVariables($Path.Trim()).TrimEnd('\')
    }

    function Add-UserPath([string]$Dir) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        if ($null -eq $key) { $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment') }
        try {
            $current = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($current) { $kind = $key.GetValueKind('Path') }
            $wanted = Get-NormalizedDir $Dir
            $present = $false
            foreach ($entry in $current.Split(';')) {
                if ($entry.Trim() -and [string]::Equals((Get-NormalizedDir $entry), $wanted, [StringComparison]::OrdinalIgnoreCase)) {
                    $present = $true
                }
            }
            if (-not $present) {
                $updated = $Dir
                if ($current.Trim()) { $updated = $current.TrimEnd(';') + ';' + $Dir }
                if ($kind -ne [Microsoft.Win32.RegistryValueKind]::String) { $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }
                $key.SetValue('Path', $updated, $kind)
                # Setting a user variable through .NET broadcasts WM_SETTINGCHANGE so
                # Explorer and new terminals pick up the updated PATH.
                [Environment]::SetEnvironmentVariable('VELA_INSTALLER_REFRESH', '1', 'User')
                [Environment]::SetEnvironmentVariable('VELA_INSTALLER_REFRESH', $null, 'User')
                Write-Step "Added $Dir to your user PATH (open a new terminal to use 'vela')."
            }
        } finally {
            $key.Close()
        }
        $inProcess = $false
        foreach ($entry in ([string]$env:Path).Split(';')) {
            if ($entry.Trim() -and [string]::Equals((Get-NormalizedDir $entry), (Get-NormalizedDir $Dir), [StringComparison]::OrdinalIgnoreCase)) {
                $inProcess = $true
            }
        }
        if (-not $inProcess) { $env:Path = ([string]$env:Path).TrimEnd(';') + ';' + $Dir }
    }

    function New-StartMenuShortcut([string]$Dir, [string]$Exe, [string]$WorkDir) {
        New-Item -ItemType Directory -Path $Dir -Force | Out-Null
        $link = Join-Path $Dir 'Vela.lnk'
        $shell = New-Object -ComObject WScript.Shell
        try {
            $shortcut = $shell.CreateShortcut($link)
            $shortcut.TargetPath = $Exe
            $shortcut.WorkingDirectory = $WorkDir
            $shortcut.IconLocation = "$Exe,0"
            $shortcut.Description = 'Lightweight SSH and SFTP client'
            $shortcut.Save()
        } finally {
            [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
        }
        Write-Step "Created Start menu shortcut $link"
    }

    function Install-Files([string]$PackageDir, [string]$InstallDir) {
        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
        $dest = Join-Path $InstallDir 'vela.exe'
        $staged = Join-Path $InstallDir 'vela.exe.new'
        $old = Join-Path $InstallDir 'vela.exe.old'

        Copy-Item -LiteralPath (Join-Path $PackageDir 'vela.exe') -Destination $staged -Force
        try {
            if (Test-Path -LiteralPath $old) {
                Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
            }
            if (Test-Path -LiteralPath $dest) {
                try {
                    Remove-Item -LiteralPath $dest -Force
                } catch {
                    # A running executable cannot be deleted but can be renamed.
                    if (Test-Path -LiteralPath $old) {
                        throw "Vela is running and '$old' is locked; close Vela and retry."
                    }
                    Move-Item -LiteralPath $dest -Destination $old
                }
            }
            Move-Item -LiteralPath $staged -Destination $dest
        } catch {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            throw
        }
        $license = Join-Path $PackageDir 'LICENSE'
        if (Test-Path -LiteralPath $license -PathType Leaf) {
            Copy-Item -LiteralPath $license -Destination (Join-Path $InstallDir 'LICENSE') -Force
        }
        Write-Step "Installed binary to $dest"
        return $dest
    }

    function Invoke-VelaInstall([object[]]$Arguments) {
        $requestedVersion = Get-EnvValue 'VELA_VERSION'
        $prerelease = ((Get-EnvValue 'VELA_PRERELEASE') -eq '1')

        $i = 0
        $list = @($Arguments | Where-Object { $null -ne $_ })
        while ($i -lt $list.Count) {
            $arg = [string]$list[$i]
            switch -Regex ($arg) {
                '\A(-v|--version|-Version)\z' {
                    if ($i + 1 -ge $list.Count -or -not [string]$list[$i + 1]) {
                        throw "Option $arg requires a version argument."
                    }
                    $requestedVersion = [string]$list[$i + 1]
                    $i += 2
                    break
                }
                '\A(-p|--prerelease|-Prerelease)\z' {
                    $prerelease = $true
                    $i++
                    break
                }
                '\A(-h|--help|-Help|-\?)\z' {
                    Show-Usage
                    return
                }
                default {
                    throw "Unknown argument: $arg (try -Help)"
                }
            }
        }

        $arch = $env:PROCESSOR_ARCHITEW6432
        if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
        if ($arch -ne 'AMD64') {
            throw "Prebuilt Windows releases are currently only available for x86_64 (detected: $arch). You can build from source with Cargo."
        }

        $sshKeygen = Find-SystemTool 'OpenSSH\ssh-keygen.exe' 'ssh-keygen.exe'
        if (-not $sshKeygen) {
            throw "Required tool 'ssh-keygen.exe' was not found. Install the OpenSSH Client optional feature (Settings > System > Optional features)."
        }

        $pubkey = Get-EnvValue 'VELA_SIGNING_PUBKEY'
        if (-not $pubkey) { $pubkey = $VelaDefaultPubkey }
        if ($pubkey.Contains("`n") -or $pubkey.Contains("`r")) {
            throw 'VELA_SIGNING_PUBKEY must be a single line.'
        }

        $baseOverride = (Get-EnvValue 'VELA_RELEASE_BASE_URL')
        $strict = -not $baseOverride

        $selectedTag = ''
        if ($requestedVersion) {
            if (-not (Test-ReleaseComponent $requestedVersion)) {
                throw "Invalid release version: '$requestedVersion'"
            }
            if ($requestedVersion.StartsWith('v')) { $selectedTag = $requestedVersion } else { $selectedTag = "v$requestedVersion" }
        }

        $tmpDir = Join-Path ([IO.Path]::GetTempPath()) ('vela-install-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $tmpDir | Out-Null
        try {
            if ($baseOverride) {
                $baseUrl = $baseOverride.TrimEnd('/')
            } elseif ($selectedTag) {
                $baseUrl = "$GitHubDownloadPrefix$selectedTag"
            } elseif ($prerelease) {
                try {
                    $selectedTag = Get-LatestReleaseTag (Join-Path $tmpDir 'releases.json')
                } catch {
                    $host.UI.WriteErrorLine("Error: $($_.Exception.Message)")
                    throw 'Could not select a published Vela release.'
                }
                $baseUrl = "$GitHubDownloadPrefix$selectedTag"
            } else {
                $baseUrl = "https://github.com/$VelaRepo/releases/latest/download"
            }

            $allowedSigners = Join-Path $tmpDir 'allowed_signers'
            [IO.File]::WriteAllText($allowedSigners, "$VelaSignerIdentity $pubkey`n", (New-Object System.Text.ASCIIEncoding))

            $manifestFile = Join-Path $tmpDir 'manifest.json'
            $manifestSig = Join-Path $tmpDir 'manifest.json.sshsig'

            Write-Step "Fetching Vela release manifest ($VelaPlatform)..."
            Get-Download (Join-ReleaseUrl $baseUrl 'manifest.json') $manifestFile $strict
            Get-Download (Join-ReleaseUrl $baseUrl 'manifest.json.sshsig') $manifestSig $strict

            Write-Step 'Verifying manifest Ed25519 signature...'
            Test-SshSignature $sshKeygen $manifestFile $manifestSig $allowedSigners 'manifest.json' $tmpDir

            try {
                $manifest = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($manifestFile, (New-Object System.Text.UTF8Encoding($false))))
            } catch {
                throw 'Could not parse manifest.json.'
            }
            $version = Get-JsonString $manifest 'version'
            if (-not $version) { throw 'Could not read release version from manifest.json.' }
            if ($selectedTag) {
                $expectedVersion = $selectedTag.Substring(1)
                if (-not ($version -ceq $expectedVersion) -or -not ((Get-JsonString $manifest 'tag') -ceq $selectedTag)) {
                    throw 'The signed version and tag do not match the selected release.'
                }
            }
            $platformEntry = Get-JsonProperty (Get-JsonProperty $manifest 'platforms') $VelaPlatform
            $asset = Get-JsonString $platformEntry 'asset'
            if (-not $asset) { throw "Platform '$VelaPlatform' was not found in manifest.json." }
            Assert-AssetName $asset
            $assetUrl = Get-JsonString $platformEntry 'url'
            $expectedSha256 = Get-JsonString $platformEntry 'sha256'
            Assert-Sha256 $expectedSha256

            if ($baseOverride) {
                $archiveUrl = Join-ReleaseUrl $baseUrl $asset
                $archiveSigUrl = Join-ReleaseUrl $baseUrl "$asset.sshsig"
            } else {
                if (-not $assetUrl.StartsWith($GitHubDownloadPrefix, [StringComparison]::Ordinal)) {
                    throw "Unexpected download URL in manifest.json: $assetUrl"
                }
                $releasePath = $assetUrl.Substring($GitHubDownloadPrefix.Length)
                $slash = $releasePath.IndexOf('/')
                if ($slash -lt 0 -or -not (Test-ReleaseComponent $releasePath.Substring(0, $slash)) -or
                    -not (Test-ReleaseComponent $releasePath.Substring($slash + 1))) {
                    throw "Unexpected download URL in manifest.json: $assetUrl"
                }
                $archiveUrl = $assetUrl
                $archiveSigUrl = "$assetUrl.sshsig"
            }

            $archiveFile = Join-Path $tmpDir $asset
            $archiveSig = Join-Path $tmpDir "$asset.sshsig"

            Write-Step "Downloading Vela $version ($asset)..."
            Get-Download $archiveUrl $archiveFile $strict
            Get-Download $archiveSigUrl $archiveSig $strict

            Write-Step 'Verifying archive Ed25519 signature and SHA-256 checksum...'
            Test-SshSignature $sshKeygen $archiveFile $archiveSig $allowedSigners $asset $tmpDir
            $actualSha256 = (Get-FileHash -LiteralPath $archiveFile -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actualSha256 -cne $expectedSha256) {
                throw "SHA-256 mismatch for $asset (expected $expectedSha256, got $actualSha256)."
            }

            $extractDir = Join-Path $tmpDir 'extract'
            Expand-VerifiedZip $archiveFile $extractDir
            $packageDir = Find-PackageDir $extractDir

            $installDir = Get-EnvValue 'VELA_INSTALL_DIR'
            if (-not $installDir) {
                if (-not $env:LOCALAPPDATA) { throw 'LOCALAPPDATA is not set; set VELA_INSTALL_DIR.' }
                $installDir = Join-Path $env:LOCALAPPDATA 'Programs\Vela'
            }
            $installDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($installDir).TrimEnd('\')

            $exe = Install-Files $packageDir $installDir

            if ((Get-EnvValue 'VELA_NO_SHORTCUT') -ne '1') {
                $startMenu = Get-EnvValue 'VELA_START_MENU_DIR'
                if (-not $startMenu) { $startMenu = [Environment]::GetFolderPath('Programs') }
                if ($startMenu) {
                    try {
                        New-StartMenuShortcut ($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($startMenu)) $exe $installDir
                    } catch {
                        Write-Warn "Could not create the Start menu shortcut: $($_.Exception.Message)"
                    }
                }
            }

            $pathNote = $false
            if ((Get-EnvValue 'VELA_NO_MODIFY_PATH') -ne '1') {
                Add-UserPath $installDir
            } else {
                $pathNote = $true
            }

            Write-Step "Vela $version installed to $installDir"
            if ($pathNote) {
                Write-Host ''
                Write-Host 'Add Vela to your PATH to launch it from a terminal:'
                Write-Host "  `$env:Path += ';$installDir'"
            } else {
                Write-Host "Open it from the Start menu, or run: vela"
            }
        } finally {
            Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    try {
        Invoke-VelaInstall $Argv
    } catch {
        $host.UI.WriteErrorLine("Error: $($_.Exception.Message)")
        # Only end the process when running as a script file; `irm | iex` must
        # not close the user's shell.
        if ($PSCommandPath) { exit 1 }
    }
} -Argv $args
