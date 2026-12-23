# One-line installer for autotd (`td`) on Windows (PowerShell).
# Usage: irm https://raw.githubusercontent.com/Benjacho/autotd/main/install.ps1 | iex
$ErrorActionPreference = "Stop"

$Repo = "Benjacho/autotd"
$Target = "x86_64-pc-windows-msvc"
$Asset = "td-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/latest/download"
$InstallDir = if ($env:TD_INSTALL_DIR) { $env:TD_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "td" }

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("td-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Tmp | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Asset
    Write-Host "Downloading $Asset..."
    Invoke-WebRequest -Uri "$BaseUrl/$Asset" -OutFile $ArchivePath

    $ChecksumsPath = Join-Path $Tmp "checksums.txt"
    try {
        Invoke-WebRequest -Uri "$BaseUrl/checksums.txt" -OutFile $ChecksumsPath
        $Expected = $null
        foreach ($line in Get-Content $ChecksumsPath) {
            $parts = $line.Trim() -split '\s+'
            if ($parts.Length -ge 2) {
                $fname = $parts[1].TrimStart('*', '.', '/')
                if ($fname -eq $Asset) { $Expected = $parts[0].ToLower(); break }
            }
        }
        if ($Expected) {
            $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLower()
            if ($Actual -ne $Expected) {
                throw "SHA-256 verification failed for $Asset (expected $Expected, got $Actual)"
            }
            Write-Host "Verified SHA-256 checksum."
        }
    } catch {
        if ($_.Exception.Message -like "*SHA-256*") { throw }
    }

    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $Tmp -Force
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $DestExe = Join-Path $InstallDir "td.exe"
    if (Test-Path $DestExe) {
        $OldExe = Join-Path $InstallDir "td.old.exe"
        if (Test-Path $OldExe) { Remove-Item $OldExe -Force -ErrorAction SilentlyContinue }
        Move-Item $DestExe $OldExe -Force
    }
    Move-Item (Join-Path $Tmp "td.exe") $DestExe -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $UserPath) { $UserPath = "" }
    $PathItems = $UserPath -split ';' | Where-Object { $_ -ne "" }
    if ($PathItems -notcontains $InstallDir) {
        $NewPath = ($PathItems + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        $env:Path = "$InstallDir;$env:Path"
        Write-Host "Added $InstallDir to your User PATH (reopen PowerShell if needed)."
    }

    Write-Host "Installed td to $DestExe"
    Write-Host ""
    Write-Host "Next: run `td init` to configure Jira, GitHub DORA, and AI memory."
} finally {
    Remove-Item $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
