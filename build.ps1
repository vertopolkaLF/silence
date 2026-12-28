Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Write-Step {
    param([string]$Message)
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-CargoPackageMetadata {
    param([string]$CargoTomlPath)

    $content = Get-Content $CargoTomlPath -Raw
    $packageBlock = [regex]::Match(
        $content,
        '(?ms)^\[package\]\s*(?<body>.*?)(?:^\[|\z)'
    )

    if (-not $packageBlock.Success) {
        throw "Could not find [package] section in $CargoTomlPath"
    }

    $body = $packageBlock.Groups["body"].Value
    $nameMatch = [regex]::Match($body, '(?m)^\s*name\s*=\s*"(?<value>[^"]+)"')
    $versionMatch = [regex]::Match($body, '(?m)^\s*version\s*=\s*"(?<value>[^"]+)"')

    if (-not $nameMatch.Success) {
        throw "Could not find package name in $CargoTomlPath"
    }
    if (-not $versionMatch.Success) {
        throw "Could not find package version in $CargoTomlPath"
    }

    [pscustomobject]@{
        Name = $nameMatch.Groups["value"].Value
        Version = $versionMatch.Groups["value"].Value
    }
}

function Assert-CommandExists {
    param([string]$Name)

    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "Required command '$Name' was not found in PATH."
    }
}

function Assert-NoRunningRepoBuilds {
    param([string]$RepoRoot)

    $repoPrefix = [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\') + '\'
    $running = Get-Process -Name silence -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($repoPrefix, [System.StringComparison]::OrdinalIgnoreCase) }

    if ($running) {
        $paths = $running | ForEach-Object { " - $($_.Path) [pid $($_.Id)]" }
        throw "Close running silence.exe instances before packaging to avoid file locks:`n$($paths -join "`n")"
    }
}

function Find-Makensis {
    $command = Get-Command makensis -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    foreach ($candidate in @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "$env:ProgramFiles\NSIS\makensis.exe",
        "$env:LOCALAPPDATA\tauri\NSIS\makensis.exe"
    )) {
        if ($candidate -and (Test-Path $candidate)) {
            return $candidate
        }
    }
    throw "makensis was not found. Install NSIS 3 (https://nsis.sourceforge.io) or add it to PATH."
}

function Invoke-Checked {
    param(
        [string]$FilePath,
        [string[]]$Arguments
    )

    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$FilePath $($Arguments -join ' ') failed with exit code $LASTEXITCODE"
    }
}

function Assert-NoForbiddenImports {
    param([string]$ExePath)

    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 64 -or [BitConverter]::ToUInt16($bytes, 0) -ne 0x5A4D) {
        throw "Invalid PE executable (missing MZ signature): $ExePath"
    }

    $peOffset = [long][BitConverter]::ToUInt32($bytes, 0x3C)
    if ($peOffset + 24 -gt $bytes.Length -or [BitConverter]::ToUInt32($bytes, [int]$peOffset) -ne 0x00004550) {
        throw "Invalid PE executable (missing PE signature): $ExePath"
    }

    $coff = $peOffset + 4
    $numSections = [int][BitConverter]::ToUInt16($bytes, [int]($coff + 2))
    $sizeOfOpt = [long][BitConverter]::ToUInt16($bytes, [int]($coff + 16))
    $opt = $coff + 20
    $optEnd = $opt + $sizeOfOpt
    if ($optEnd -gt $bytes.Length -or $sizeOfOpt -lt 2) {
        throw "Invalid PE executable (truncated optional header): $ExePath"
    }

    $magic = [BitConverter]::ToUInt16($bytes, [int]$opt)
    if ($magic -eq 0x10B) {
        $numRvaOffset = $opt + 92
        $importDirOffset = $opt + 104
    }
    elseif ($magic -eq 0x20B) {
        $numRvaOffset = $opt + 108
        $importDirOffset = $opt + 120
    }
    else {
        throw ("Unsupported PE optional header magic 0x{0:X}: {1}" -f $magic, $ExePath)
    }

    if ($importDirOffset + 8 -gt $optEnd) {
        throw "Invalid PE executable (import directory outside optional header): $ExePath"
    }

    $numRva = [BitConverter]::ToUInt32($bytes, [int]$numRvaOffset)
    if ($numRva -lt 2) {
        throw "PE executable has no import directory: $ExePath"
    }

    $importRva = [long][BitConverter]::ToUInt32($bytes, [int]$importDirOffset)
    if ($importRva -eq 0) {
        throw "PE executable has empty import directory: $ExePath"
    }

    $sections = New-Object System.Collections.Generic.List[object]
    for ($i = 0; $i -lt $numSections; $i++) {
        $sec = $optEnd + ([long]$i * 40)
        if ($sec + 40 -gt $bytes.Length) {
            throw "Invalid PE executable (truncated section table): $ExePath"
        }
        $sections.Add([pscustomobject]@{
            VirtualSize = [long][BitConverter]::ToUInt32($bytes, [int]($sec + 8))
            VirtualAddress = [long][BitConverter]::ToUInt32($bytes, [int]($sec + 12))
            RawSize = [long][BitConverter]::ToUInt32($bytes, [int]($sec + 16))
            RawPtr = [long][BitConverter]::ToUInt32($bytes, [int]($sec + 20))
        })
    }

    $resolveRva = {
        param([long]$Rva)
        foreach ($section in $sections) {
            $span = [Math]::Max($section.VirtualSize, $section.RawSize)
            $delta = $Rva - $section.VirtualAddress
            if ($delta -ge 0 -and $delta -lt $span -and $delta -lt $section.RawSize) {
                $offset = $section.RawPtr + $delta
                if ($offset -ge 0 -and $offset -lt $bytes.Length) {
                    return $offset
                }
            }
        }
        return -1L
    }

    $desc = & $resolveRva $importRva
    if ($desc -lt 0) {
        throw "Could not map PE import directory RVA for: $ExePath"
    }

    $imports = New-Object System.Collections.Generic.HashSet[string]([System.StringComparer]::OrdinalIgnoreCase)
    while ($desc + 20 -le $bytes.Length) {
        $origFirstThunk = [BitConverter]::ToUInt32($bytes, [int]$desc)
        $timeDateStamp = [BitConverter]::ToUInt32($bytes, [int]($desc + 4))
        $forwarderChain = [BitConverter]::ToUInt32($bytes, [int]($desc + 8))
        $nameRva = [long][BitConverter]::ToUInt32($bytes, [int]($desc + 12))
        $firstThunk = [BitConverter]::ToUInt32($bytes, [int]($desc + 16))
        if ($origFirstThunk -eq 0 -and $timeDateStamp -eq 0 -and $forwarderChain -eq 0 -and $nameRva -eq 0 -and $firstThunk -eq 0) {
            break
        }
        if ($nameRva -ne 0) {
            $nameOff = & $resolveRva $nameRva
            if ($nameOff -lt 0) {
                throw "Could not map PE imported DLL name RVA for: $ExePath"
            }
            $end = [Array]::IndexOf($bytes, [byte]0, [int]$nameOff)
            if ($end -lt 0) {
                throw "Unterminated PE imported DLL name in: $ExePath"
            }
            $dllName = [System.Text.Encoding]::ASCII.GetString($bytes, [int]$nameOff, $end - [int]$nameOff)
            [void]$imports.Add($dllName)
        }
        $desc += 20
    }

    if (-not $imports.Contains("kernel32.dll")) {
        throw "PE import check sanity failure (kernel32.dll not found): $ExePath"
    }
    if ($imports.Contains("vertdll.dll")) {
        throw "Forbidden import vertdll.dll detected in $ExePath (see rust-lang/rust#165915)."
    }
}

function Copy-PortableApp {
    param(
        [string]$SourceExe,
        [string]$PortableDir,
        [string]$ZipPath
    )

    if (Test-Path $PortableDir) {
        Remove-Item $PortableDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $PortableDir -Force | Out-Null
    Copy-Item $SourceExe (Join-Path $PortableDir "silence.exe") -Force

    if (Test-Path $ZipPath) {
        Remove-Item $ZipPath -Force
    }
    Compress-Archive -Path (Join-Path $PortableDir '*') -DestinationPath $ZipPath -Force
}

$repoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$cargoTomlPath = Join-Path $repoRoot "Cargo.toml"
$package = Get-CargoPackageMetadata -CargoTomlPath $cargoTomlPath
$coreVersionMatch = [regex]::Match($package.Version, '^(?<core>\d+\.\d+\.\d+)')
if (-not $coreVersionMatch.Success) {
    throw "Could not extract numeric X.Y.Z version from package version '$($package.Version)'"
}
$viVersion = "$($coreVersionMatch.Groups['core'].Value).0"
$versionRoot = Join-Path $repoRoot ("dist\" + $package.Version)
$stagingRoot = Join-Path $versionRoot "_staging"
$safeName = ($package.Name.ToLowerInvariant() -replace '[^a-z0-9]+', '-').Trim('-')

$targets = @(
    @{ Triple = "x86_64-pc-windows-msvc"; Arch = "x64" },
    @{ Triple = "i686-pc-windows-msvc"; Arch = "x86" },
    @{ Triple = "aarch64-pc-windows-msvc"; Arch = "arm64" }
)

Assert-CommandExists -Name "cargo"
$makensis = Find-Makensis
Assert-CommandExists -Name "rustup"
Assert-NoRunningRepoBuilds -RepoRoot $repoRoot

Write-Step "Preparing dist\$($package.Version)"
New-Item -ItemType Directory -Path $versionRoot -Force | Out-Null
if (Test-Path $stagingRoot) {
    Remove-Item $stagingRoot -Recurse -Force
}
foreach ($legacyDir in @("portable", "msi")) {
    $legacyPath = Join-Path $versionRoot $legacyDir
    if (Test-Path $legacyPath) {
        Remove-Item $legacyPath -Recurse -Force
    }
}
Get-ChildItem $versionRoot -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Extension -in @(".zip", ".msi", ".exe") } |
    Remove-Item -Force
New-Item -ItemType Directory -Path $stagingRoot -Force | Out-Null

Write-Step "Ensuring Rust targets are installed"
& rustup target add ($targets | ForEach-Object { $_.Triple })
if ($LASTEXITCODE -ne 0) {
    throw "rustup target add failed with exit code $LASTEXITCODE"
}

$failures = New-Object System.Collections.Generic.List[string]

Push-Location $repoRoot
try {
    foreach ($target in $targets) {
        $triple = $target.Triple
        $arch = $target.Arch
        $portableDir = Join-Path $stagingRoot "portable-$arch"
        $zipPath = Join-Path $versionRoot "$safeName-$($package.Version)-windows-$arch-portable.zip"
        $finalInstallerPath = Join-Path $versionRoot "$safeName-$($package.Version)-windows-$arch-setup.exe"
        $builtExe = Join-Path $repoRoot "target\$triple\release\silence.exe"

        try {
            Write-Step "Building $arch ($triple)"
            Invoke-Checked -FilePath "cargo" -Arguments @("build", "--release", "--locked", "--target", $triple)
            if (-not (Test-Path $builtExe)) {
                throw "Expected built executable was not found: $builtExe"
            }
            Assert-NoForbiddenImports -ExePath $builtExe

            Copy-PortableApp -SourceExe $builtExe -PortableDir $portableDir -ZipPath $zipPath

            Write-Step "Building NSIS installer for $arch"
            $defines = @()
            if ($arch -eq 'x64' -and $env:SILENCE_SIGNED_DRIVER) {
                $driverDir = (Resolve-Path -LiteralPath $env:SILENCE_SIGNED_DRIVER).Path
                & "$repoRoot\driver\verify-package.ps1" -Package $driverDir
                & "$repoRoot\driver\build-helper.ps1" -OutputDir "$stagingRoot\driver"
                $defines = @("/DSILENCE_DRIVER=$driverDir", "/DSILENCE_HELPER=$stagingRoot\driver\SilenceAudioSetup.exe")
            }
            Invoke-Checked -FilePath $makensis -Arguments (@(
                "/V2",
                "/DVERSION=$($package.Version)",
                "/DVI_VERSION=$viVersion",
                "/DARCH=$arch",
                "/DSOURCE_EXE=$builtExe",
                "/DOUT_FILE=$finalInstallerPath",
                "/DICON=$(Join-Path $repoRoot 'assets\app.ico')",
                "/DDRIVER_NOTICE=$repoRoot\driver\MS-PL.txt"
            ) + $defines + @( (Join-Path $repoRoot "installer\silence.nsi") ))
        }
        catch {
            $failures.Add("${arch}: $($_.Exception.Message)")
            Write-Warning "Build for $arch failed: $($_.Exception.Message)"
        }
    }
}
finally {
    Pop-Location
}

if ($failures.Count -gt 0) {
    Write-Host ""
    Write-Host "Completed with failures:" -ForegroundColor Yellow
    $failures | ForEach-Object { Write-Host " - $_" -ForegroundColor Yellow }
    exit 1
}

if (Test-Path $stagingRoot) {
    Remove-Item $stagingRoot -Recurse -Force
}

Write-Host ""
Write-Host "Build outputs are ready in $versionRoot" -ForegroundColor Green
