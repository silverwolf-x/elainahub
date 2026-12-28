# Drives the real window, tray and installer. It clicks, installs and uninstalls, so it only runs on CI.
# -Setup is any older version, -Upgrade is the installer to publish and -Version its version.
# The admin page itself is a web page and is not tested here.
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Plugin,
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Upgrade,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'gui.ps1 takes over the desktop; run it only on a CI runner.' }

$Exe = (Resolve-Path $Exe).Path
$Plugin = (Resolve-Path $Plugin).Path
$Setup = (Resolve-Path $Setup).Path
$Upgrade = (Resolve-Path $Upgrade).Path
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$Port = 8417
$Gateway = "http://127.0.0.1:$Port"
$Data = Join-Path $env:LOCALAPPDATA 'elainahub'

Add-Type -AssemblyName System.Drawing, System.Windows.Forms, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Win {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct NotifyIconId { public int cbSize; public IntPtr hWnd; public int uID; public Guid guid; }
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hwnd, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hwnd, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);
    public static void Click(int x, int y) { SetCursorPos(x, y); System.Threading.Thread.Sleep(300); mouse_event(2, 0, 0, 0, UIntPtr.Zero); mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr hwnd, int attr, out RECT r, int size);
    [DllImport("shell32.dll")] public static extern int Shell_NotifyIconGetRect(ref NotifyIconId id, out RECT r);
    public static IntPtr[] Windows(uint pid, string classPrefix) {
        var found = new List<IntPtr>();
        EnumWindows((h, l) => {
            uint p; GetWindowThreadProcessId(h, out p);
            var s = new StringBuilder(256); GetClassName(h, s, 256);
            if (p == pid && s.ToString().StartsWith(classPrefix)) found.Add(h);
            return true;
        }, IntPtr.Zero);
        return found.ToArray();
    }
    [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern uint RegisterWindowMessage(string name);
    public static string ChildText(IntPtr parent) {
        var all = new StringBuilder();
        EnumChildWindows(parent, (h, l) => { all.Append(Title(h)).Append(' '); return true; }, IntPtr.Zero);
        return all.ToString();
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr result);
    public static string Title(IntPtr h) { var s = new StringBuilder(512); GetWindowText(h, s, 512); return s.ToString(); }
}
'@
[void][Win]::SetProcessDPIAware()

$WM_CLOSE = 0x10; $WM_KEYDOWN = 0x100; $WM_LBUTTONDOWN = 0x201; $WM_LBUTTONUP = 0x202; $WM_RBUTTONUP = 0x205; $TRAY = 0x8001; $NIN_BALLOONUSERCLICK = 0x405
$VK_RETURN = 0x0D; $VK_DOWN = 0x28

$results = [ordered]@{}
$numbers = [ordered]@{}
$script:failed = 0
function Check([string]$name, [bool]$ok, [string]$evidence = '') {
    $results[$name] = [pscustomobject]@{ ok = $ok; evidence = $evidence }
    if (-not $ok) { $script:failed++ }
    Write-Host ('{0}  {1}  {2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $evidence)
}
function Section([string]$name, [scriptblock]$body) {
    Write-Host "::group::$name"
    try { . $body }
    catch { Check "$name (aborted)" $false "$($_.Exception.Message) @ line $($_.InvocationInfo.ScriptLineNumber)" }
    finally { Stop-App; Write-Host '::endgroup::' }
}
function Wait-Until([scriptblock]$test, [int]$ms = 10000, [string]$what = 'condition') {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $value = & $test
        if ($value) { return $value }
        if ($clock.ElapsedMilliseconds -gt $ms) { throw "timed out after $ms ms waiting for $what" }
        Start-Sleep -Milliseconds 50
    }
}

# ---- process, window, port (toolkit independent) ----
$script:started = [Collections.Generic.List[Diagnostics.Process]]::new()
function Start-App([string]$path = $Exe, [string[]]$arguments = @()) {
    # No redirection: Start-Process then goes through ShellExecute, as a double click does.
    $p = if ($arguments) { Start-Process $path -ArgumentList $arguments -PassThru } else { Start-Process $path -PassThru }
    # Without a handle taken while it runs, ExitCode reads as null later.
    $null = $p.Handle
    $script:started.Add($p)
    $p
}
function Stop-App {
    foreach ($p in $script:started) {
        if (-not $p.HasExited) { $p.Kill($true); [void]$p.WaitForExit(5000) }
    }
    $script:started.Clear()
}
function Get-Window($p) {
    $found = [Win]::Windows($p.Id, 'elainahub-')
    if ($found.Count) { $found[0] } else { $null }
}
function Test-Listening { [bool]([Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners() | Where-Object Port -eq $Port) }
function Test-PortFree {
    $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
    try { $l.Start(); $true } catch [Net.Sockets.SocketException] { $false } finally { $l.Stop() }
}
function Get-Tree([int]$root) {
    $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name
    $ids = [Collections.Generic.HashSet[int]]::new()
    [void]$ids.Add($root)
    do {
        $grew = $false
        foreach ($c in $all) { if ($ids.Contains([int]$c.ParentProcessId) -and $ids.Add([int]$c.ProcessId)) { $grew = $true } }
    } while ($grew)
    $all | Where-Object { $ids.Contains([int]$_.ProcessId) }
}
function Measure-Memory([string]$label, $p) {
    Start-Sleep -Seconds 8
    $rows = foreach ($c in Get-Tree $p.Id) {
        $live = Get-Process -Id $c.ProcessId -ErrorAction Ignore
        if ($live) { [pscustomobject]@{ name = $c.Name; private = $live.PrivateMemorySize64 } }
    }
    if (-not $rows) { throw "$label : the app is not running, nothing to measure" }
    $total = ($rows | Measure-Object private -Sum).Sum
    $own = ($rows | Where-Object name -eq 'elainahub.exe' | Measure-Object private -Sum).Sum
    $numbers["$label private MB (tree)"] = [math]::Round($total / 1MB, 1)
    $numbers["$label private MB (elainahub.exe)"] = [math]::Round($own / 1MB, 1)
    $numbers["$label processes"] = @($rows).Count
    Write-Host "$label : $(($rows | ForEach-Object { '{0}={1:n1}' -f $_.name, ($_.private / 1MB) }) -join ', ')"
}
function Save-Screen([string]$name, $hwnd) {
    $r = [Win+RECT]::new()
    # 句柄是 0 时截整个主屏幕。
    if ($hwnd -eq [IntPtr]::Zero) { $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds; $r.Right = $b.Width; $r.Bottom = $b.Height }
    elseif ([Win]::DwmGetWindowAttribute($hwnd, 9, [ref]$r, 16) -ne 0) { [void][Win]::GetWindowRect($hwnd, [ref]$r) }
    $bmp = [Drawing.Bitmap]::new($r.Right - $r.Left, $r.Bottom - $r.Top)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $bmp.Save((Join-Path $Out "$name.png"))
    $bmp.Dispose()
}
# ---- gateway HTTP ----
$http = [Net.Http.HttpClient]::new()
$http.Timeout = [TimeSpan]::FromSeconds(10)
function Invoke-Gateway([string]$method, [string]$path, $body = $null, [string]$key = '', [string]$admin = '') {
    $req = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($method), "$Gateway$path")
    if ($key) { $req.Headers.Add('Authorization', "Bearer $key") }
    if ($admin) { $req.Headers.Add('x-elaina-admin', $admin) }
    if ($null -ne $body) { $req.Content = [Net.Http.StringContent]::new(($body | ConvertTo-Json -Depth 8 -Compress), [Text.Encoding]::UTF8, 'application/json') }
    $res = $http.Send($req)
    [pscustomobject]@{ status = [int]$res.StatusCode; text = $res.Content.ReadAsStringAsync().Result }
}
function Invoke-Chat([string]$key, [string]$model = 'gpt-6.2-sol') {
    Invoke-Gateway POST '/v1/chat/completions' @{ model = $model; messages = @(@{ role = 'user'; content = 'hello' }) } $key
}

# ---- panel ----
function Send-Tray($hwnd, [uint32[]]$what) { foreach ($one in $what) { [void][Win]::PostMessage($hwnd, $TRAY, 0, $one) } }
function Wait-Panel($hwnd) { [void](Wait-Until -what 'the panel' -test { [Win]::IsWindowVisible($hwnd) }) }
function Hide-Panel($hwnd) {
    [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
    [void](Wait-Until -what 'the panel to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
    # A tray click right after this counts as the click that closed it.
    Start-Sleep -Milliseconds 400
}
function Open-Panel($hwnd) {
    Send-Tray $hwnd $WM_LBUTTONDOWN, $WM_LBUTTONUP
    Wait-Panel $hwnd
}
function Get-Names($hwnd) {
    $all = [Windows.Automation.AutomationElement]::FromHandle($hwnd).FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)
    @($all | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
}
function Invoke-Button($hwnd, [string]$name) {
    $by = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    $found = Wait-Until -what "the button $name" -test { [Windows.Automation.AutomationElement]::FromHandle($hwnd).FindFirst('Descendants', $by) }
    $at = $found.Current.BoundingRectangle
    [Win]::Click($at.X + $at.Width / 2, $at.Y + $at.Height / 2)
}
# Stands in for every browser: writes down what it was started with, and does not use the one-time link up.
$browsers = 'msedge.exe', 'chrome.exe', 'firefox.exe', 'iexplore.exe' | ForEach-Object { "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\$_" }
$opened = Join-Path $env:RUNNER_TEMP 'opened.txt'
function Set-FakeBrowser([bool]$on) {
    if (-not $on) { $browsers | Where-Object { Test-Path $_ } | Remove-Item -Recurse; return }
    $script = Join-Path $env:RUNNER_TEMP 'browser.py'
    "import sys`nopen(r'$opened', 'a', encoding='utf-8').write(' '.join(sys.argv[1:]) + '\n')" | Set-Content $script -Encoding utf8
    $python = Join-Path (Split-Path (Get-Command python).Source) 'pythonw.exe'
    foreach ($key in $browsers) {
        New-Item $key -Force | Out-Null
        Set-ItemProperty $key -Name Debugger -Value "`"$python`" -I `"$script`""
    }
}
function Wait-Dialog($p) {
    Wait-Until -what 'a message box' -ms 20000 -test { $d = [Win]::Windows($p.Id, '#32770'); if ($d.Count) { $d[0] } }
}

# ---- mock upstream ----
$mockScript = Join-Path $env:RUNNER_TEMP 'mock_upstream.py'
@'
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
EVIL = '<img src=x onerror="globalThis.hacked=1"><script>globalThis.hacked=1</script>'
MODELS = ([EVIL, "evil-echo", "evil-fail"] if PORT == 9402 else
          ["deepseek-v4-flash", "deepseek-v4-pro"] if PORT == 9401 else
          ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra", "gpt-6.1-sol", "gpt-6-astra", "gpt-6-sol"])

class Mock(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send(self, status, body, headers=()):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def do_HEAD(self):
        self.send(200, {})

    def do_GET(self):
        if self.path == "/v1/models":
            self.send(200, {"object": "list", "data": [{"id": m} for m in MODELS]})
        elif self.path == "/user/balance" and PORT == 9401:
            self.send(200, {"is_available": True, "balance_infos": [
                {"currency": "CNY", "total_balance": "0.38"}, {"currency": "USD", "total_balance": "0.00"}]})
        else:
            self.send(404, {"error": {"message": "not found"}})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if self.path not in ("/v1/chat/completions", "/v1/responses") + (("/v1/messages",) if PORT == 9401 else ()):
            return self.send(404, {"error": {"message": "not found"}})
        if not body:
            return self.send(400, {"error": {"message": "model is required"}})
        time.sleep(0.02)
        if body.get("model") == "gpt-6-sol":
            return self.send(400, {"error": {"message": "mock rejects this model"}})
        if body.get("model") == "evil-fail":
            return self.send(503, {"error": {"message": EVIL, "type": EVIL}}, [("x-evil", EVIL)])
        usage = {"prompt_tokens": 42, "completion_tokens": 7, "input_tokens": 42, "output_tokens": 7}
        self.send(200, {"model": EVIL if PORT == 9402 else body.get("model"), "usage": usage, "choices": [{"message": {"content": "hi"}}]},
                  [("x-request-id", "mock-1")] + ([("x-evil", EVIL)] if PORT == 9402 else []))

ThreadingHTTPServer(("127.0.0.1", PORT), Mock).serve_forever()
'@ | Set-Content $mockScript -Encoding utf8
$mocks = foreach ($mockPort in 9400, 9401, 9402) {
    Start-Process python -ArgumentList '-I', $mockScript, $mockPort -PassThru -WindowStyle Hidden -RedirectStandardError (Join-Path $Out "mock-$mockPort.log")
}

try {
    try { Set-DisplayResolution -Width 1920 -Height 1080 -Force | Out-Null }
    catch { Write-Host "::warning::could not change the display resolution: $($_.Exception.Message)" }
    if (Test-Path $Data) { throw "$Data already exists on this runner" }
    Wait-Until -what 'the mocks' -test { @([Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners() | Where-Object Port -in 9400, 9401, 9402).Count -ge 3 } | Out-Null

    $script:key = ''
    # Channels and requests to look at, added through the API of a windowless instance.
    Section 'data' {
        $printed = Join-Path $Out 'headless.txt'
        $app = Start-Process $Exe -ArgumentList '--headless' -PassThru -RedirectStandardOutput $printed
        $null = $app.Handle
        $script:started.Add($app)
        $admin = Wait-Until -what 'the address' -test { if ((Get-Content $printed -Raw) -match '#t=(\S+)') { $Matches[1] } }
        foreach ($one in @{ name = '主力中转'; base_url = 'http://127.0.0.1:9400'; keys = 'sk-mock-1' }, @{ name = 'deepseek'; base_url = 'http://127.0.0.1:9401'; keys = "sk-mock-2`nsk-mock-2b`nsk-mock-2c" }, @{ name = '名字特别特别长的备用中转站 long-name-relay'; base_url = 'http://127.0.0.1:9402'; keys = 'sk-mock-3' }) {
            $made = Invoke-Gateway POST '/api/upstreams' ($one + @{ allow_private = $true }) '' $admin
            Check "1 channel $($one.name)" ($made.status -eq 200) $(if ($made.status -ne 200) { $made.text })
        }
        $script:key = ((Invoke-Gateway GET '/api/clients/default/key' $null '' $admin).text | ConvertFrom-Json).key
        $codes = foreach ($i in 1..8) { (Invoke-Chat $script:key $(if ($i % 4 -eq 0) { 'gpt-6-sol' } else { 'gpt-6.2-sol' })).status }
        $codes += (Invoke-Chat $script:key 'evil-echo').status
        $codes += (Invoke-Chat $script:key 'deepseek-v4-flash').status
        $codes += (Invoke-Chat $script:key 'gpt-6.2-sol').status
        Check '1 requests go through the gateway' ($codes -contains 200) "statuses $($codes -join ' ')"
        $quit = Wait-Until -what 'the hidden window' -test { $w = [Win]::Windows($app.Id, 'elainahub.headless'); if ($w.Count) { $w[0] } }
        [void][Win]::PostMessage($quit, $WM_CLOSE, 0, 0)
        Check '1 windowless instance stops when asked' ($app.WaitForExit(5000) -and (Test-PortFree))
    }

    Section 'panel' {
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Wait-Panel $hwnd
        Start-Sleep -Seconds 2
        Save-Screen 'panel' $hwnd
        $names = Get-Names $hwnd
        Check '2 the panel shows today and the last requests' (($names -join ' ') -match '今日花费' -and ($names -join ' ') -match '主力中转') ($names -join ' / ')
        $rect = [Win+RECT]::new()
        [void][Win]::GetWindowRect($hwnd, [ref]$rect)
        $work = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
        Check '2 the panel is inside the work area' ($rect.Left -ge $work.Left -and $rect.Top -ge $work.Top -and $rect.Right -le $work.Right -and $rect.Bottom -le $work.Bottom) "$($rect.Left),$($rect.Top) to $($rect.Right),$($rect.Bottom) in $work"
        $icon = [Win+NotifyIconId]::new(); $icon.cbSize = [Runtime.InteropServices.Marshal]::SizeOf($icon); $icon.hWnd = $hwnd; $icon.uID = 1
        [void][Win]::PostMessage($hwnd, [Win]::RegisterWindowMessage('TaskbarCreated'), 0, 0)
        Start-Sleep -Milliseconds 800
        $hr = [Win]::Shell_NotifyIconGetRect([ref]$icon, [ref]$rect)
        Check '2 tray icon registered, also after TaskbarCreated' ($hr -eq 0) ('HRESULT 0x{0:X8}' -f $hr)

        Hide-Panel $hwnd
        Check '2 hidden: gateway still answers' ((Invoke-Chat $script:key).status -eq 200)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        Open-Panel $hwnd
        Check '2 a left click on the tray icon opens the panel' $true "$($clock.ElapsedMilliseconds) ms"
        [void][Win]::GetWindowRect($hwnd, [ref]$rect)
        [Win]::Click(($rect.Left + $rect.Right) / 2, $rect.Top + 14)
        Start-Sleep -Milliseconds 300
        [Win]::Click(200, 200)
        [void](Wait-Until -what 'the panel to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        Check '2 a click elsewhere closes it' $true
        Start-Sleep -Milliseconds 400
        $second = Start-App
        $done = $second.WaitForExit(8000)
        Wait-Panel $hwnd
        Check '2 a second launch opens the same panel' ($done -and $second.ExitCode -eq 0 -and (Get-Window $app) -eq $hwnd) "second process exit $($second.ExitCode)"

        Set-FakeBrowser $true
        try {
            Invoke-Button $hwnd '打开管理页'
            $link = Wait-Until -what 'the browser' -test { if ((Test-Path $opened) -and (Get-Content $opened -Raw) -match '127\.0\.0\.1:8417/#o=([0-9a-f]+)') { $Matches[1] } }
        }
        finally { Set-FakeBrowser $false }
        $codes = foreach ($i in 1..2) { (Invoke-Gateway POST '/api/session' @{ ticket = $link }).status }
        Check '2 the admin page starts the default browser with a link that works once' (($codes -join ' ') -eq '200 403') "statuses $($codes -join ' ')"
        [void](Wait-Until -what 'the panel to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        Start-Sleep -Milliseconds 400
        Open-Panel $hwnd
        Invoke-Button $hwnd '打开管理页'
        Start-Sleep -Seconds 12
        $bmp = [Drawing.Bitmap]::new(1920, 1080)
        $canvas = [Drawing.Graphics]::FromImage($bmp)
        try { $canvas.CopyFromScreen(0, 0, 0, 0, $bmp.Size) } finally { $canvas.Dispose() }
        $bmp.Save((Join-Path $Out 'browser.png')); $bmp.Dispose()

        $themes = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
        New-Item $themes -ErrorAction Ignore | Out-Null
        Set-ItemProperty $themes AppsUseLightTheme 0 -Type DWord
        Open-Panel $hwnd
        Start-Sleep -Seconds 1
        Save-Screen 'panel-dark' $hwnd
        Set-ItemProperty $themes AppsUseLightTheme 1 -Type DWord
        Hide-Panel $hwnd

        Send-Tray $hwnd $WM_RBUTTONUP
        $menu = Wait-Until -what 'the tray menu' -test { $m = [Win]::Windows($app.Id, '#32768'); if ($m.Count) { $m[0] } }
        Start-Sleep -Milliseconds 300
        Save-Screen 'tray-menu' $menu
        foreach ($vk in $VK_DOWN, $VK_DOWN, $VK_DOWN, $VK_RETURN) { [void][Win]::PostMessage($hwnd, $WM_KEYDOWN, $vk, 0); Start-Sleep -Milliseconds 100 }
        $exited = $app.WaitForExit(3000)
        Check '2 quit from the tray menu' ($exited -and $app.ExitCode -eq 0 -and (Test-PortFree)) "exited $exited"

        $app = Start-App $Exe @('--tray', '--data', (Join-Path $env:RUNNER_TEMP 'empty-data'))
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        Start-Sleep -Seconds 1
        Check '2 --tray starts with the icon only' (-not [Win]::IsWindowVisible($hwnd))
        Open-Panel $hwnd
        Start-Sleep -Seconds 1
        Save-Screen 'panel-empty' $hwnd
    }

    # The banners on screen now; the system forgets a tray notification once it is gone.
    # The database is copied first, because Windows keeps it open. Not its -shm: Windows locks parts of that,
    # and SQLite rebuilds it from the -wal.
    function Get-Toasts {
        $store = Join-Path $env:LOCALAPPDATA 'Microsoft\Windows\Notifications'
        $copy = Join-Path $env:RUNNER_TEMP 'toasts'
        if (Test-Path $copy) { Remove-Item $copy -Recurse -Force }
        New-Item -ItemType Directory $copy | Out-Null
        Get-ChildItem $store -Filter 'wpndatabase.db*' | Where-Object Name -NotLike '*-shm' | Copy-Item -Destination $copy
        $read = Join-Path $env:RUNNER_TEMP 'toasts.py'
        "import sqlite3, sys`nfor row in sqlite3.connect(sys.argv[1]).execute('SELECT Payload FROM Notification'): print(row[0].decode('utf-8', 'replace') if isinstance(row[0], bytes) else row[0])" | Set-Content $read -Encoding utf8
        (python -I -X utf8 $read (Join-Path $copy 'wpndatabase.db')) -join "`n"
    }
    # Runners start with "do not disturb" on, which hides every banner. The switch has no name, so it is found by its place.
    function Stop-DoNotDisturb {
        $screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
        $kind = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
        $bell = { [Windows.Automation.AutomationElement]::RootElement.FindAll('Descendants', $kind) | Where-Object { $_.Current.Name -match 'Do not disturb on' } | Select-Object -First 1 }
        $found = & $bell
        if (-not $found) { return }
        $at = $found.Current.BoundingRectangle
        [Win]::Click($at.X + $at.Width / 2, $at.Y + $at.Height / 2)
        Start-Sleep 3
        [Win]::Click($screen.Width - 41, $screen.Height - 379)
        Start-Sleep 1
        [Win]::Click($at.X + $at.Width / 2, $at.Y + $at.Height / 2)
        Wait-Until -what 'do not disturb to be off' -test { -not (& $bell) } | Out-Null
    }
    Section 'notification' {
        Stop-DoNotDisturb
        $data = Join-Path $env:RUNNER_TEMP 'notify-data'
        New-Item -ItemType Directory -Force (Join-Path $data 'plugins') | Out-Null
        Copy-Item $Plugin (Join-Path $data 'plugins\sample.dll')
        $app = Start-App $Exe @('--data', $data)
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Wait-Panel $hwnd
        Set-FakeBrowser $true
        try {
            Remove-Item $opened -ErrorAction Ignore
            Invoke-Button $hwnd '打开管理页'
            $link = Wait-Until -what 'the browser' -test { if ((Test-Path $opened) -and (Get-Content $opened -Raw) -match '#o=([0-9a-f]+)') { $Matches[1] } }
        }
        finally { Set-FakeBrowser $false }
        $admin = ((Invoke-Gateway POST '/api/session' @{ ticket = $link }).text | ConvertFrom-Json).token
        $one = ((Invoke-Gateway GET '/api/plugins' $null '' $admin).text | ConvertFrom-Json).items | Where-Object id -eq 'sample'
        $enabled = (Invoke-Gateway POST '/api/plugins/sample/enable' @{ sha256 = $one.sha256 } '' $admin).text
        Check '6 the plugin file runs' (($enabled | ConvertFrom-Json).stopped -eq '') $enabled
        # Another program has the focus and the panel is hidden, which is when a notification matters.
        $other = Start-Process notepad -PassThru
        $script:started.Add($other)
        $front = Wait-Until -what 'the other program in front' -test {
            $other.Refresh()
            if ($other.MainWindowHandle -ne 0) { [void][Win]::SetForegroundWindow($other.MainWindowHandle) }
            $f = [Win]::GetForegroundWindow()
            if ($f -ne 0 -and $f -ne $hwnd) { $f }
        }
        $sent = Invoke-Gateway POST '/api/plugins/sample/action/notify' @{ from = 'gui test' } '' $admin
        $toasts = ''
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($clock.ElapsedMilliseconds -lt 10000 -and $toasts -notmatch 'gui test') { $toasts = Get-Toasts }
        Start-Sleep 1
        if (-not ($toasts -match '样例通知' -and $toasts -match 'gui test')) {
            # 只为下次的日志能看出原因，不重试。
            Save-Screen 'notification-missing' ([IntPtr]::Zero)
            $kind = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
            $quiet = [Windows.Automation.AutomationElement]::RootElement.FindAll('Descendants', $kind) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match 'Do not disturb' }
            Write-Host "do not disturb buttons: $(if ($quiet) { $quiet -join '; ' } else { 'none found' })"
            Write-Host "notify action returned: $($sent.status) $($sent.text)"
        }
        Check '6 the system got the notification' ($toasts -match '样例通知' -and $toasts -match 'gui test') "$toasts"
        Check '6 it did not take the focus' ([Win]::GetForegroundWindow() -ne $hwnd) "front window before $front"
        Send-Tray $hwnd $NIN_BALLOONUSERCLICK
        Wait-Panel $hwnd
        Check '6 clicking it opens the panel' $true
    }

    Section 'start-up time and memory' {
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Measure-Memory 'panel open' $app
        Hide-Panel $hwnd
        Measure-Memory 'hidden in tray' $app
        Stop-App
        foreach ($mode in 'panel', 'headless') {
            $times = foreach ($i in 1..5) {
                [void](Wait-Until -what 'the port to be free' -test { -not (Test-Listening) })
                $clock = [Diagnostics.Stopwatch]::StartNew()
                $app = if ($mode -eq 'panel') { Start-App } else { Start-App $Exe @('--headless') }
                while (-not (Test-Listening)) {
                    if ($clock.ElapsedMilliseconds -gt 10000 -or $app.HasExited) { throw "$mode start never listened" }
                    Start-Sleep -Milliseconds 2
                }
                $status = (Invoke-Gateway GET '/').status
                if ($status -ne 200) { throw "first request returned $status" }
                $clock.Elapsed.TotalMilliseconds
                if ($mode -eq 'headless' -and $i -eq 5) { Measure-Memory 'headless' $app }
                Stop-App
            }
            $sorted = @($times | Sort-Object)
            $numbers["$mode start to first answered request ms (median of 5)"] = [math]::Round($sorted[2], 1)
            $numbers["$mode start to first answered request ms (min..max)"] = '{0:n1}..{1:n1}' -f $sorted[0], $sorted[4]
        }
    }

    Section 'start-up problems' {
        function Test-Problem([string]$name, [string]$expect) {
            $app = Start-App
            $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
            Wait-Panel $hwnd
            Start-Sleep -Seconds 4
            $text = (Get-Names $hwnd) -join ' '
            Check $name ($text -match $expect) $text
            Save-Screen 'panel-problem' $hwnd
            Stop-App
        }
        $blocker = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
        $blocker.Start()
        try { Test-Problem '5 occupied port: the panel still opens and says why' '8417' }
        finally { $blocker.Stop() }

        $config = Join-Path $Data 'config.toml'
        $saved = [IO.File]::ReadAllBytes($config)
        [IO.File]::WriteAllText($config, '{')
        try {
            Test-Problem '5 damaged config: the panel still opens and says why' 'config.toml'
            Check '5 damaged config is left for the user' ([IO.File]::ReadAllText($config) -eq '{')
        }
        finally { [IO.File]::WriteAllBytes($config, $saved) }
    }

    Section 'installer' {
        $install = Join-Path $env:LOCALAPPDATA 'Programs\elainahub'
        $installed = Join-Path $install 'elainahub.exe'
        $menuLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'elainahub.lnk'
        $deskLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'elainahub.lnk'
        $uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7C1B5E0A-3F62-4B8E-9D4A-E1A1A0B5C2D7}_is1'
        function Invoke-Setup([string]$file, [string]$log, [string[]]$extra = @()) {
            $p = Start-Process $file -ArgumentList (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$(Join-Path $Out $log)") + $extra) -PassThru
            $null = $p.Handle
            if (-not $p.WaitForExit(120000)) { $p.Kill($true); throw "$log did not finish in 120 s" }
            $p.ExitCode
        }
        $code = Invoke-Setup $Setup 'install.log' @('/TASKS=desktopicon')
        $shown = (Get-ItemProperty $uninstallKey).DisplayVersion
        Check '4 silent per-user install' ($code -eq 0 -and (Test-Path $installed) -and (Test-Path $menuLink) -and (Test-Path $deskLink) -and $shown -eq '0.0.1') "exit $code, version $shown, files, both shortcuts, HKCU entry"

        [void](Start-Process $menuLink)
        $app = Wait-Until -what 'the installed app' -test { Get-Process elainahub -ErrorAction Ignore | Where-Object Path -eq $installed | Select-Object -First 1 }
        $null = $app.Handle
        $script:started.Add($app)
        $hwnd = Wait-Until -what 'its window' -test { Get-Window $app }
        Wait-Panel $hwnd
        Check '4 installed app starts from the Start menu' ([Win]::IsWindowVisible($hwnd)) "$($app.Path)"
        # Only the tray icon is left, as it is most of the time.
        Hide-Panel $hwnd

        $code = Invoke-Setup $Upgrade 'upgrade.log'
        $shown = (Get-ItemProperty $uninstallKey).DisplayVersion
        $gone = $app.WaitForExit(3000)
        Check '4 upgrade over a running instance' ($code -eq 0 -and $gone -and $shown -eq $Version) "exit $code, old process exited $gone with $($app.ExitCode), version $shown"

        $app = Start-App $installed
        $hwnd = Wait-Until -what 'the upgraded window' -test { Get-Window $app }
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        Check '4 upgraded app starts with its data' ((Invoke-Chat $script:key).status -eq 200)

        $uninstaller = (Get-ItemProperty $uninstallKey).UninstallString.Trim('"')
        $code = Invoke-Setup $uninstaller 'uninstall.log'
        # unins000 hands over to a copy of itself in TEMP and returns early.
        [void](Wait-Until -what 'the uninstaller to finish' -ms 30000 -test { -not (Test-Path $uninstallKey) -and -not (Test-Path $install) })
        $left = @($install, $menuLink, $deskLink, $uninstallKey | Where-Object { Test-Path $_ })
        Check '4 silent uninstall over a running instance' ($code -eq 0 -and $app.WaitForExit(3000) -and $left.Count -eq 0) "exit $code, left: $(if ($left) { $left -join ', ' } else { 'nothing' }); user data kept: $(Test-Path $Data)"

        # A --headless instance has no visible window; setup and uninstall still have to stop it.
        $code = Invoke-Setup $Setup 'install-headless.log'
        $app = Start-App $installed @('--headless')
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        $code = Invoke-Setup $Upgrade 'upgrade-headless.log'
        $gone = $app.WaitForExit(3000)
        Check '4 upgrade over a headless instance' ($code -eq 0 -and $gone -and (Get-ItemProperty $uninstallKey).DisplayVersion -eq $Version) "exit $code, old process exited $gone$(if ($gone) { " with $($app.ExitCode)" })"
        Stop-App
        $app = Start-App $installed @('--headless')
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        $code = Invoke-Setup (Get-ItemProperty $uninstallKey).UninstallString.Trim('"') 'uninstall-headless.log'
        $gone = $app.WaitForExit(15000)
        [void](Wait-Until -what 'the uninstaller to finish' -ms 30000 -test { -not (Test-Path $uninstallKey) })
        Start-Sleep -Seconds 2
        Check '4 uninstall over a headless instance' ($code -eq 0 -and $gone -and -not (Test-Path $install)) "exit $code, process exited $gone, program folder left: $(Test-Path $install)"
    }
}
finally {
    Stop-App
    foreach ($m in $mocks) { if (-not $m.HasExited) { $m.Kill() } }
    $lines = @('| check | result | evidence |', '|---|---|---|')
    foreach ($k in $results.Keys) { $lines += "| $k | $(if ($results[$k].ok) { 'pass' } else { 'FAIL' }) | $($results[$k].evidence -replace '\|', '/' -replace '\s+', ' ') |" }
    $lines += '', '| measure | value |', '|---|---|'
    foreach ($k in $numbers.Keys) { $lines += "| $k | $($numbers[$k]) |" }
    $lines | Set-Content (Join-Path $Out 'results.md') -Encoding utf8
    $lines | Add-Content $env:GITHUB_STEP_SUMMARY -Encoding utf8
    $lines | ForEach-Object { Write-Host $_ }
}
if ($script:failed) { Write-Host "::error::$($script:failed) GUI checks failed"; exit 1 }
