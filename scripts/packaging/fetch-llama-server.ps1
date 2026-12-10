# fetch-llama-server.ps1
#
# Downloads the pinned llama.cpp llama-server Windows builds (Vulkan + CPU
# by default; the pinned CUDA 12.4 pair is opt-in via -IncludeCuda until the
# bundled-vs-acceleration-pack distribution decision is made),
# verifies them against pinned SHA-256 checksums, and extracts them into
# apps/desktop/src-tauri/binaries/ for bundling as Tauri resources.
#
# SECURITY: verification fails closed. On any checksum mismatch this script
# deletes the unverified download and exits nonzero. The build must never
# bundle or distribute an unverified runtime.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts/packaging/fetch-llama-server.ps1
#         add -IncludeCuda to also fetch the pinned CUDA 12.4 llama-server
#         zip + cudart zip (~660 MB download) into binaries/cuda/.

param(
    [switch]$IncludeCuda
)

$ErrorActionPreference = "Stop"

# ---- Pinned release -------------------------------------------------------
# When updating: change the tag, commit, and checksums together, and update
# THIRD_PARTY_LICENSES and docs/packaging-process-model.md in the same commit.
$PinnedTag    = "b9859"
$PinnedCommit = "4fc4ec5541b243957ae5099edb67372f8f3b550e"

$Artifacts = @(
    @{
        Name    = "llama-$PinnedTag-bin-win-vulkan-x64.zip"
        Sha256  = "5e7794aa22ba34c8e223934b0b3e14cd441612f26e9f06a4a0e5f47b9e7f577b"
        Variant = "vulkan"
    },
    @{
        Name    = "llama-$PinnedTag-bin-win-cpu-x64.zip"
        Sha256  = "c9aa80f233a7d1749341860f11723b912d4cfd6eec19434c3d00bba0abc9f85c"
        Variant = "cpu"
    }
)

# Phase 6 CUDA pin (opt-in): official llama.cpp Windows CUDA 12.4 builds for
# $PinnedTag, SHA-256 as published with the GitHub release assets. 12.4 is
# pinned over 13.3 for driver compatibility reach. The cudart zip carries
# only runtime DLLs and is merged into the directory the llama zip created.
# Not fetched by default: whether CUDA ships bundled in the installer or as
# an optional acceleration pack is still the open distribution decision in
# docs/roadmap.md ("Update strategy"). The Rust core additionally requires
# an NVIDIA GPU (DXGI probe) before CUDA enters the selection order.
if ($IncludeCuda) {
    $Artifacts += @(
        @{
            Name    = "llama-$PinnedTag-bin-win-cuda-12.4-x64.zip"
            Sha256  = "05ae4f4f0b141a11c72dd18b58af28356725be99f2bdd1867e3787601b3de9ec"
            Variant = "cuda"
        },
        @{
            Name    = "cudart-llama-bin-win-cuda-12.4-x64.zip"
            Sha256  = "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6"
            Variant = "cuda"
            Merge   = $true
        }
    )
}

$BaseUrl = "https://github.com/ggml-org/llama.cpp/releases/download/$PinnedTag"

# ---- Paths ----------------------------------------------------------------
$RepoRoot   = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$BinDir     = Join-Path $RepoRoot "apps\desktop\src-tauri\binaries"
$CacheDir   = Join-Path $RepoRoot "scripts\packaging\.cache"

New-Item -ItemType Directory -Force -Path $BinDir, $CacheDir | Out-Null

Write-Host "Pinned llama.cpp release: $PinnedTag ($PinnedCommit)"

foreach ($artifact in $Artifacts) {
    $zipPath    = Join-Path $CacheDir $artifact.Name
    $extractDir = Join-Path $BinDir $artifact.Variant

    # Download (reuse cache if the cached file already verifies)
    $needDownload = $true
    if (Test-Path $zipPath) {
        $existing = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
        if ($existing -eq $artifact.Sha256) {
            Write-Host "[cache ] $($artifact.Name) already downloaded and verified."
            $needDownload = $false
        } else {
            Write-Host "[cache ] $($artifact.Name) cached copy fails verification; re-downloading."
            Remove-Item -Force $zipPath
        }
    }

    if ($needDownload) {
        $url = "$BaseUrl/$($artifact.Name)"
        Write-Host "[fetch ] $url"
        Invoke-WebRequest -Uri $url -OutFile $zipPath -UseBasicParsing
    }

    # Verify -- FAIL CLOSED on mismatch
    $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
    if ($actual -ne $artifact.Sha256) {
        Remove-Item -Force $zipPath -ErrorAction SilentlyContinue
        Write-Error @"
CHECKSUM MISMATCH for $($artifact.Name)
  expected: $($artifact.Sha256)
  actual:   $actual
The unverified download has been deleted. Packaging must not proceed until a
valid checksum matches the pinned artifact. Refusing to continue.
"@
        exit 1
    }
    Write-Host "[verify] $($artifact.Name) sha256 OK."

    if ($artifact.Merge) {
        # cudart zip: merge its DLLs (flattened) into the variant directory
        # the llama CUDA artifact created earlier in this same run. Never
        # wipe that directory here.
        if (-not (Test-Path $extractDir)) {
            throw "Merge target $extractDir is missing; the CUDA llama artifact must be fetched before the cudart artifact."
        }
        $mergeDir = "$extractDir-cudart-merge"
        if (Test-Path $mergeDir) { Remove-Item -Recurse -Force $mergeDir }
        Expand-Archive -Path $zipPath -DestinationPath $mergeDir -Force

        $dlls = Get-ChildItem -Recurse -Path $mergeDir -Filter "*.dll" -File
        if (-not $dlls) {
            Remove-Item -Recurse -Force $mergeDir
            throw "No DLLs found inside $($artifact.Name); refusing to continue."
        }
        foreach ($dll in $dlls) {
            Copy-Item -Force -Path $dll.FullName -Destination (Join-Path $extractDir $dll.Name)
        }
        Remove-Item -Recurse -Force $mergeDir
        Write-Host "[merge ] cudart DLLs from $($artifact.Name) -> $extractDir"
    } else {
        # Extract
        if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir }
        Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
        Write-Host "[unpack] -> $extractDir"

        # Locate llama-server.exe (release zips may nest binaries in a subfolder)
        $serverExe = Get-ChildItem -Recurse -Path $extractDir -Filter "llama-server.exe" | Select-Object -First 1
        if (-not $serverExe) {
            Write-Error "llama-server.exe not found inside $($artifact.Name); refusing to continue."
            exit 1
        }
        # Flatten so the binary and its DLLs sit at $extractDir root
        if ($serverExe.DirectoryName -ne $extractDir) {
            Get-ChildItem -Path $serverExe.DirectoryName | Move-Item -Destination $extractDir -Force
        }

        # Prune everything except llama-server.exe and its DLLs (release zips
        # include many other tools that Omnira does not ship).
        Get-ChildItem -Path $extractDir -Recurse -File |
            Where-Object { $_.Name -ne "llama-server.exe" -and $_.Extension -ne ".dll" } |
            Remove-Item -Force
        Get-ChildItem -Path $extractDir -Directory | Remove-Item -Recurse -Force
    }

    Write-Host "[ready ] $($artifact.Variant): $(Join-Path $extractDir 'llama-server.exe')"
}

# Reserve the CUDA resource slot (tauri.conf.json binaries/cuda -> runtimes/cuda)
# when CUDA was not fetched.
if (-not $IncludeCuda) {
    $CudaPlaceholder = Join-Path $BinDir "cuda"
    New-Item -ItemType Directory -Force -Path $CudaPlaceholder | Out-Null
}

Write-Host ""
Write-Host "All runtimes fetched and verified for release $PinnedTag."
if (-not $IncludeCuda) {
    Write-Host "CUDA slot reserved at $CudaPlaceholder (empty; re-run with -IncludeCuda to fetch the pinned CUDA 12.4 pair)."
}
Write-Host "Binaries directory: $BinDir (gitignored -- never commit binaries)."
