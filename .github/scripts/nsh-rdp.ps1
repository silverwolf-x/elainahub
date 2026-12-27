# Opens a loopback remote desktop session on the runner and shows both UIs in it, also across a reconnect. CI only.
param(
    [Parameter(Mandatory)][string]$Web,
    [Parameter(Mandatory)][string]$Nsh,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'nsh-rdp.ps1 changes the machine; run it only on a CI runner.' }
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$apps = (New-Item -ItemType Directory -Force C:\rdp-apps).FullName
Copy-Item $Web (Join-Path $apps 'web.exe')
Copy-Item $Nsh (Join-Path $apps 'nsh.exe')
Add-Type -AssemblyName System.Drawing, System.Windows.Forms

function Save-Screen([string]$name) {
    $size = [Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = [Drawing.Bitmap]::new($size.Width, $size.Height)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $bmp.Save((Join-Path $Out "$name.png"))
    $bmp.Dispose()
}
function Wait-Until([scriptblock]$test, [int]$seconds, [string]$what) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $value = & $test
        if ($value) { return $value }
        if ($clock.Elapsed.TotalSeconds -gt $seconds) { Save-Screen 'timeout'; query session | Write-Host; throw "timed out waiting for $what" }
        Start-Sleep -Milliseconds 500
    }
}
function Connect-Session { Start-Process mstsc -ArgumentList '/v:127.0.0.2', '/w:1280', '/h:860' -PassThru }

$user = 'rdptest'
$password = [Convert]::ToBase64String([Security.Cryptography.RandomNumberGenerator]::GetBytes(18)) + 'aA1!'
New-LocalUser $user -Password (ConvertTo-SecureString $password -AsPlainText -Force) | Out-Null
Add-LocalGroupMember Administrators $user
$server = 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server'
Set-ItemProperty $server fDenyTSConnections 0
Set-ItemProperty "$server\WinStations\RDP-Tcp" UserAuthentication 0
Enable-NetFirewallRule -DisplayGroup 'Remote Desktop'
$client = 'HKCU:\Software\Microsoft\Terminal Server Client'
New-Item $client -Force | Out-Null
Set-ItemProperty $client AuthenticationLevelOverride 0 -Type DWord
cmdkey /generic:TERMSRV/127.0.0.2 "/user:$env:COMPUTERNAME\$user" "/pass:$password" | Out-Null
if ($LASTEXITCODE) { throw "cmdkey failed: $LASTEXITCODE" }
# Everyone who logs on runs this; the runner's own session is already logged on.
$startup = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\StartUp\show.cmd'
'@echo off\r\nstart "" C:\rdp-apps\nsh.exe\r\n:wait\r\nif not exist C:\rdp-apps\next.txt (ping -n 2 127.0.0.1 >nul & goto wait)\r\ntaskkill /f /im nsh.exe\r\nping -n 3 127.0.0.1 >nul\r\nstart "" C:\rdp-apps\web.exe\r\n'.Replace('\r\n', [Environment]::NewLine) | Set-Content $startup -Encoding ascii

$mstsc = Connect-Session
$facts = [Collections.Generic.List[string]]::new()
function Add-Fact([string]$text) { $facts.Add("- $text"); Write-Host $text }
$app = Wait-Until -seconds 180 -what 'nsh.exe in the remote session' -test { Get-Process nsh -ErrorAction Ignore | Select-Object -First 1 }
Start-Sleep -Seconds 20
$app.Refresh()
Save-Screen 'rdp-nsh'
Add-Fact "sessions: $((query session) -join ' / ' -replace '\s+', ' ')"
# query.exe exits with 1 even when it worked, and the step would end with that code.
$global:LASTEXITCODE = 0
Add-Fact "nsh.exe runs in session $($app.SessionId), this script in $((Get-Process -Id $PID).SessionId)"
Add-Fact "nsh.exe graphics modules: $(@($app.Modules.ModuleName | Where-Object { $_ -match '^(d3d|dxgi|d2d1|dcomp)' }) -join ', ')"
Add-Fact "nsh.exe private MB in the session: $([math]::Round($app.PrivateMemorySize64 / 1MB, 1))"

$mstsc.Kill()
Start-Sleep -Seconds 10
$cpu = (Get-Process -Id $app.Id).CPU
Start-Sleep -Seconds 10
Add-Fact "nsh.exe CPU ms per second while disconnected: $([math]::Round(((Get-Process -Id $app.Id).CPU - $cpu) * 100, 1))"
$mstsc = Connect-Session
Start-Sleep -Seconds 20
Save-Screen 'rdp-nsh-reconnected'
Add-Fact "nsh.exe is still running after the reconnect: $(-not (Get-Process -Id $app.Id).HasExited)"

New-Item (Join-Path $apps 'next.txt') | Out-Null
$app = Wait-Until -seconds 60 -what 'web.exe in the remote session' -test { Get-Process web -ErrorAction Ignore | Select-Object -First 1 }
Start-Sleep -Seconds 25
Save-Screen 'rdp-web'
Get-ChildItem "C:\Users\$user*\AppData\Local\elainahub\nsh.log" -ErrorAction Ignore | ForEach-Object { Copy-Item $_ $Out; Add-Fact "nsh.log: $($_.Length) bytes" }
$facts | Set-Content (Join-Path $Out 'facts.md') -Encoding utf8
$facts | Add-Content $env:GITHUB_STEP_SUMMARY -Encoding utf8
$mstsc.Kill()
