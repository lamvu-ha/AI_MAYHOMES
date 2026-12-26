# Phat hanh ban moi Minhland Chat len GitHub Releases. Cac may khac tu thay ban moi (trong ~2 phut khi may ranh, bam "Cap nhat", hoac ngay khi mo lai app)
# (khong hoi lai).
#
# Chay trong PowerShell:
#   .\phat-hanh.ps1 -Notes "Sua loi WhatsApp mat khung chat"
#   .\phat-hanh.ps1 -Notes "..." -Version 0.5.0      (tu dat so phien ban; mac dinh tang so cuoi: 0.4.1 -> 0.4.2)
#   .\phat-hanh.ps1 -Notes "..." -NoInstall          (khong cai ban moi len may nay)
#
# Can: gh (GitHub CLI) da dang nhap (gh auth login), tep khoa ky ban phat hanh (tao 1 lan bang -Keygen).
param(
    [string]$Notes,
    [string]$Version,
    [switch]$NoInstall,
    [switch]$Keygen
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$proj = Join-Path $root 'multiz'
$key = 'G:\ollama-models\apikey\minhland-release-key.txt'
$builtExe = Join-Path $proj 'target\release\minhland-chat.exe'

# build.rs can windres (nhung bieu tuong / thong tin app) - chay lai moi khi doi so phien ban. Tim trong goi WinLibs (winget).
if (-not $env:WINDRES -and -not (Get-Command x86_64-w64-mingw32-windres -ErrorAction SilentlyContinue)) {
    $wr = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Recurse -Filter windres.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($wr) { $env:WINDRES = $wr.FullName; $env:PATH = "$($wr.DirectoryName);$env:PATH" }
}

# chay lenh ngoai (cargo, gh): dong tien trinh ghi ra stderr khong phai loi, chi xet ma thoat
function Native([scriptblock]$b) {
    $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    try { & $b 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $old }
}

function Run-App([string[]]$argv) {
    $quoted = $argv | ForEach-Object { '"' + $_ + '"' }
    $p = Start-Process -FilePath $builtExe -ArgumentList $quoted -Wait -PassThru
    return $p.ExitCode
}

if ($Keygen) {
    # tao cap khoa ky (chi lam 1 lan). Khoa bi mat ma hoa theo tai khoan Windows nay; khoa cong khai dan vao src/update.rs
    if (-not (Test-Path $builtExe)) { Native { cargo build --release --manifest-path "$proj\Cargo.toml" }; if ($LASTEXITCODE) { throw "build loi" } }
    if ((Run-App @('--release-keygen', $key)) -ne 0) { throw (Get-Content "$key.err" -Raw) }
    Write-Host "Da tao khoa: $key"
    Write-Host "Khoa cong khai (dan vao PUBKEY trong multiz\src\update.rs):"
    Get-Content "$key.pub"
    exit 0
}

if (-not $Notes) { throw 'Thieu -Notes "ban nay co gi moi"' }
$gh = (Get-Command gh -ErrorAction SilentlyContinue).Source
if (-not $gh -and (Test-Path 'C:\Program Files\GitHub CLI\gh.exe')) { $gh = 'C:\Program Files\GitHub CLI\gh.exe' }
if (-not $gh) { throw 'Chua cai GitHub CLI (gh). Cai: winget install GitHub.cli, roi: gh auth login' }
if (-not (Test-Path $key)) { throw "Khong thay tep khoa $key (tao bang .\phat-hanh.ps1 -Keygen)" }

$upd = Get-Content "$proj\src\update.rs" -Raw -Encoding UTF8
$repo = [regex]::Match($upd, 'pub const REPO: &str = "([^"]*)"').Groups[1].Value
if (-not $repo) { throw 'Chua dat REPO trong multiz\src\update.rs' }

# 1) so phien ban moi
$tomlPath = Join-Path $proj 'Cargo.toml'
$toml = [IO.File]::ReadAllText($tomlPath)
$re = [regex]'(?m)^version = "([0-9.]+)"'
$cur = $re.Match($toml).Groups[1].Value
if (-not $Version) { $p = $cur.Split('.'); $p[$p.Length - 1] = [string]([int]$p[$p.Length - 1] + 1); $Version = $p -join '.' }
Write-Host "Phien ban: $cur -> $Version"
$toml = $re.Replace($toml, "version = `"$Version`"", 1)
[IO.File]::WriteAllText($tomlPath, $toml)

# 2) build
Native { cargo build --release --manifest-path "$proj\Cargo.toml" }
if ($LASTEXITCODE) { throw 'build loi' }

# 3) ky va tao latest.json
$dist = Join-Path $root "dist\v$Version"
New-Item -ItemType Directory -Force $dist | Out-Null
$exe = Join-Path $dist 'MinhlandChat.exe'
Copy-Item $builtExe $exe -Force
$notesFile = Join-Path $dist 'notes.txt'
[IO.File]::WriteAllText($notesFile, $Notes)
$manifest = Join-Path $dist 'latest.json'
if ((Run-App @('--release-sign', $exe, $Version, $key, $manifest, $notesFile)) -ne 0) { throw (Get-Content "$manifest.err" -Raw) }

# 4) dang len GitHub (ban "latest" moi nhat la ban cac may khac se tai)
Native { & $gh release create "v$Version" $exe $manifest --repo $repo --title "Minhland Chat $Version" --notes-file $notesFile }
if ($LASTEXITCODE) { throw 'dang len GitHub loi' }
Write-Host "Da phat hanh v$Version tren https://github.com/$repo/releases"

# 5) cai len may nay
if (-not $NoInstall) {
    $run = Get-Process -Name MinhlandChat -ErrorAction SilentlyContinue | Select-Object -First 1
    $dst = if ($run -and $run.Path) { $run.Path } else { Join-Path $env:LOCALAPPDATA 'Programs\Minhland Chat\MinhlandChat.exe' }
    Copy-Item $dst "$dst.bak-before-$Version" -Force
    # dong em truoc de Chrome kip luu phien dang nhap (buoc tat lam WhatsApp phai quet lai ma QR); con sot moi buoc tat
    Start-Process $exe -ArgumentList "--quit" -Wait
    Stop-Process -Name MinhlandChat -Force -ErrorAction SilentlyContinue
    $t = 0
    while ((Get-Process -Name MinhlandChat -ErrorAction SilentlyContinue) -and $t -lt 30) { Start-Sleep -Milliseconds 500; $t++ }
    Copy-Item $exe $dst -Force
    Start-Process $dst
    Write-Host "Da cai v$Version len may nay va mo lai app."
}
