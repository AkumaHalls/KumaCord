# Runs one KumaCord autotest role against a disposable hub + LiveKit, on ports that never touch
# the real 7890/7997. The app gets its own --settings-dir, so the user's settings and clip library
# are left alone. Logs and clips stay in %TEMP%\kuma-devtest\<role>.
#
#   powershell -ExecutionPolicy Bypass -File tools\autotest.ps1 -Role clips-e -TimeoutSec 240
param(
    [ValidateSet("idle", "clips-a", "clips-b", "clips-g", "clips-p", "clips-s", "clips-w", "clips-e", "clips-ab")]
    [string]$Role = "clips-e",
    [int]$TimeoutSec = 180
)
$ErrorActionPreference = "Continue"
$R = Split-Path -Parent $PSScriptRoot
$B = Join-Path $R "target\debug"
$G = Join-Path $env:TEMP "kuma-devtest"
$LK = Join-Path $R "bin\livekit-server.exe"
if (-not (Test-Path (Join-Path $B "KumaCord.exe"))) { "build first: cargo build -p voxhub-app"; exit 2 }
Remove-Item $G -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$G\data" -Force | Out-Null
New-Item -ItemType Directory "$G\settings" -Force | Out-Null
@"
server_name = "devtest"
server_password = "x"
owner = "dono"
bind = "127.0.0.1:7996"
public_host = "127.0.0.1"
[livekit]
api_key = "APIdev0000001"
api_secret = "0123456789abcdef0123456789abcdef0123456789abcdef"
signal_port = 7960
rtc_tcp_port = 7961
rtc_udp_port = 7962
use_external_ip = false
"@ | Set-Content "$G\data\config.toml" -Encoding ascii
$hub = Start-Process (Join-Path $B "kumacord-server.exe") -ArgumentList "--data-dir `"$G\data`" --livekit-bin `"$LK`" --log-dir `"$G\hub`"" -WindowStyle Hidden -PassThru
Start-Sleep 4
$env:VOX_NO_PLAYBACK = "1"; $env:VOX_NO_MIC = "1"; $env:VOX_FAKE_CAMERA = "1"
# The Arena Breakout run follows a log of its own instead of the game's real one.
if ($Role -eq "clips-ab") { $env:KUMA_ARENA_LOG = "$G\arena\ABInfinite.log" }
$app = Start-Process (Join-Path $B "KumaCord.exe") -ArgumentList "--autotest $Role --server http://127.0.0.1:7996 --password x --name dono --run-id devtest --settings-dir `"$G\settings`" --log-dir `"$G\$Role`"" -PassThru
$deadline = (Get-Date).AddSeconds($TimeoutSec)
while ((Get-Date) -lt $deadline -and -not $app.HasExited) { Start-Sleep 2 }
if (-not $app.HasExited) { "RESULT: TIMEOUT"; Stop-Process -Id $app.Id -Force } else { "RESULT: exit=$($app.ExitCode)" }
if ($hub -and -not $hub.HasExited) { Stop-Process -Id $hub.Id -Force }
Get-CimInstance Win32_Process -Filter "Name='livekit-server.exe'" | Where-Object { $_.CommandLine -match [regex]::Escape($G) } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
$log = Get-ChildItem "$G\$Role" -Filter "*.log" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
if ($log) { Select-String -Path $log.FullName -Pattern "AUTOTEST|clips:" | Select-Object -Last 40 | ForEach-Object { $_.Line } }
