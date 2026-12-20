# Builds Sahm, signs the update, and publishes it as a GitHub release.
# Installed copies of Sahm find the new version through latest.json.
#
#   1. Bump "version" in src-tauri\tauri.conf.json and src-tauri\Cargo.toml.
#   2. Write what changed in release-notes.md (Arabic is fine, keep it UTF-8).
#   3. Run:  .\release.ps1
#
# Needs the signing key at %USERPROFILE%\.tauri\sahm.key. Without that exact
# key, installed copies refuse the update. Keep a backup of it somewhere safe.
# (This file is ASCII on purpose: Windows PowerShell 5.1 misreads UTF-8 scripts.)

param(
    [string]$Repo = "Yussif20/sahm",
    [string]$NotesFile = "release-notes.md"
)

# "Continue": PowerShell 5.1 turns anything gh or cargo prints on stderr into a
# fatal error under "Stop". Native commands are checked with $LASTEXITCODE instead,
# and the file commands below carry -ErrorAction Stop themselves.
$ErrorActionPreference = "Continue"
$root = $PSScriptRoot
Set-Location $root -ErrorAction Stop

$keyPath = Join-Path $env:USERPROFILE ".tauri\sahm.key"
if (-not (Test-Path $keyPath)) { throw "Signing key not found: $keyPath" }

$conf = [IO.File]::ReadAllText((Join-Path $root "src-tauri\tauri.conf.json")) | ConvertFrom-Json
$version = $conf.version
$tag = "v$version"
Write-Host "Releasing Sahm $version to $Repo"

$cargoVersion = (Select-String -Path (Join-Path $root "src-tauri\Cargo.toml") -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
if ($cargoVersion -ne $version) { throw "Cargo.toml says $cargoVersion but tauri.conf.json says $version" }

gh repo view $Repo --json name | Out-Null
if ($LASTEXITCODE -ne 0) { throw "GitHub repo $Repo not found (or gh is not logged in)" }
gh release view $tag --repo $Repo 2>$null | Out-Null
if ($LASTEXITCODE -eq 0) { throw "Release $tag already exists: bump the version first" }

$notesPath = Join-Path $root $NotesFile
$notes = if (Test-Path $notesPath) { [IO.File]::ReadAllText($notesPath).Trim() } else { "" }

# Build. The target dir must be absolute, or tauri puts it under src-tauri\src-tauri.
$env:CARGO_TARGET_DIR = Join-Path $root "src-tauri\target-installer"
$env:TAURI_SIGNING_PRIVATE_KEY = [IO.File]::ReadAllText($keyPath)
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""
npx tauri build
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$nsis = Join-Path $env:CARGO_TARGET_DIR "release\bundle\nsis"
$setupName = "Sahm_${version}_x64-setup.exe"
$setup = Join-Path $nsis $setupName
$sig = "$setup.sig"
if (-not (Test-Path $sig)) { throw "No signature next to the installer: $sig" }

$manifest = [ordered]@{
    version   = $version
    notes     = $notes
    pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    platforms = [ordered]@{
        "windows-x86_64" = [ordered]@{
            signature = [IO.File]::ReadAllText($sig).Trim()
            url       = "https://github.com/$Repo/releases/download/$tag/$setupName"
        }
    }
}
$latest = Join-Path $nsis "latest.json"
[IO.File]::WriteAllText($latest, ($manifest | ConvertTo-Json -Depth 5), (New-Object Text.UTF8Encoding $false))

# A copy next to the project, like before, for installing by hand.
Get-ChildItem $root -Filter "Sahm_*_setup.exe" | Remove-Item -ErrorAction Stop
Copy-Item $setup (Join-Path $root "Sahm_${version}_setup.exe") -ErrorAction Stop

# The same installer under a name that never changes, so one link always
# gives the newest: https://github.com/<repo>/releases/latest/download/Sahm_setup.exe
$shareable = Join-Path $nsis "Sahm_setup.exe"
Copy-Item $setup $shareable -Force -ErrorAction Stop

$ghArgs = @("release", "create", $tag, $setup, $shareable, $latest, "--repo", $Repo, "--title", "Sahm $version")
if ($notes) { $ghArgs += @("--notes-file", $notesPath) } else { $ghArgs += @("--notes", "") }
gh @ghArgs
if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }

Write-Host "Done: https://github.com/$Repo/releases/tag/$tag"
