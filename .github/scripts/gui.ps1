# Drives the real window, tray and installer. It clicks, installs and uninstalls, so it only runs on CI.
# -Part runs one share of the sections, so that four machines can split the work.
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Plugin,
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Upgrade,
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][ValidateSet('desk', 'window', 'looks', 'use')][string]$Part
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'gui.ps1 takes over the desktop; run it only on a CI runner.' }

$Exe = (Resolve-Path $Exe).Path
$Plugin = (Resolve-Path $Plugin).Path
# Every part starts with the first two: the rest need the channels they add and close_to_tray.
$parts = @{
    'first run' = 'desk', 'window', 'looks', 'use'
    'tray' = 'desk', 'window', 'looks', 'use'
    'notification' = @('desk')
    'start-up time and memory' = @('desk')
    'window behaviour' = @('window')
    'interface' = 'looks', 'use'
    'start-up problems still open the window' = @('looks')
    'installer' = @('looks')
}
if ($Part -in $parts['installer']) {
    $Setup = (Resolve-Path $Setup).Path
    $Upgrade = (Resolve-Path $Upgrade).Path
}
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

$WM_CLOSE = 0x10; $WM_KEYDOWN = 0x100; $WM_LBUTTONUP = 0x202; $WM_RBUTTONUP = 0x205; $TRAY = 0x8001; $NIN_BALLOONUSERCLICK = 0x405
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
    if (-not $parts.ContainsKey($name)) { throw "section '$name' belongs to no part" }
    if ($Part -notin $parts[$name]) { return }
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
function Get-WebViews { @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*elainahub*webview*' }) }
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
    if ([Win]::DwmGetWindowAttribute($hwnd, 9, [ref]$r, 16) -ne 0) { [void][Win]::GetWindowRect($hwnd, [ref]$r) }
    $bmp = [Drawing.Bitmap]::new($r.Right - $r.Left, $r.Bottom - $r.Top)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $bmp.Save((Join-Path $Out "$name.png"))
    $bmp.Dispose()
}
function Get-CaptionBrightness($hwnd) {
    $r = [Win+RECT]::new()
    [void][Win]::DwmGetWindowAttribute($hwnd, 9, [ref]$r, 16)
    $bmp = [Drawing.Bitmap]::new(1, 1)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen([int](($r.Left + $r.Right) / 2), $r.Top + 12, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $c = $bmp.GetPixel(0, 0)
    $bmp.Dispose()
    [int](($c.R + $c.G + $c.B) / 3)
}
function Show-OnTop($hwnd) {
    # HWND_TOPMOST, keep size, move to the corner so the whole window is on screen.
    [void][Win]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0001)
    [void][Win]::SetForegroundWindow($hwnd)
}

# ---- gateway HTTP ----
$http = [Net.Http.HttpClient]::new()
$http.Timeout = [TimeSpan]::FromSeconds(10)
function Invoke-Gateway([string]$method, [string]$path, $body = $null, [string]$key = '') {
    $req = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($method), "$Gateway$path")
    if ($key) { $req.Headers.Add('Authorization', "Bearer $key") }
    if ($null -ne $body) { $req.Content = [Net.Http.StringContent]::new(($body | ConvertTo-Json -Depth 8 -Compress), [Text.Encoding]::UTF8, 'application/json') }
    $res = $http.Send($req)
    [pscustomobject]@{ status = [int]$res.StatusCode; text = $res.Content.ReadAsStringAsync().Result }
}
function Invoke-Chat([string]$key, [string]$model = 'gpt-6.2-sol') {
    Invoke-Gateway POST '/v1/chat/completions' @{ model = $model; messages = @(@{ role = 'user'; content = 'hello' }) } $key
}

# ---- page driving (WebView2 specific: DevTools protocol) ----
# The runner is elevated, where WebView2 ignores WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS; the machine policy still applies.
$policy = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments'
function Set-DebugPort([bool]$on) {
    if ($on) {
        if (-not (Test-Path $policy)) { New-Item $policy -Force | Out-Null }
        Set-ItemProperty $policy -Name 'elainahub.exe' -Value '--remote-debugging-port=9222'
    } elseif (Test-Path $policy) { Remove-Item $policy -Recurse }
}
Set-DebugPort $true
$script:ws = $null
$script:cdpId = 0
$script:pageErrors = [Collections.Generic.List[string]]::new()
function Write-Diagnostics {
    Get-Process msedgewebview2, elainahub -ErrorAction Ignore | ForEach-Object { Write-Host "diag process $($_.Id) $($_.Name) title='$($_.MainWindowTitle)'" }
    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | ForEach-Object { Write-Host "diag cmd $($_.CommandLine)" }
    [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners() | ForEach-Object { Write-Host "diag listen $_" }
    try { Write-Host "diag targets $(Invoke-WebRequest http://127.0.0.1:9222/json/list -TimeoutSec 5)" }
    catch { Write-Host "diag targets unavailable: $($_.Exception.Message)" }
}
function Connect-Page {
    try { $target = Wait-Until -what 'the DevTools page target' -ms 20000 -test {
        if (-not ([Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners() | Where-Object Port -eq 9222)) { return }
        Invoke-RestMethod http://127.0.0.1:9222/json/list | ForEach-Object { $_ } | Where-Object { $_.type -eq 'page' -and $_.url -like 'http://127.0.0.1:*' } | Select-Object -First 1
    } }
    catch { Write-Diagnostics; throw }
    $script:ws = [Net.WebSockets.ClientWebSocket]::new()
    # GetResult() of a plain Task still emits an object, which would leak into the callers' return values.
    $null = $script:ws.ConnectAsync($target.webSocketDebuggerUrl, [Threading.CancellationToken]::None).GetAwaiter().GetResult()
    [void](Invoke-Cdp 'Runtime.enable')
    [void](Invoke-Cdp 'Log.enable')
    [void](Wait-Until -what 'the page to load its state' -test { Invoke-Js "typeof state !== 'undefined' && !!state" })
}
function Invoke-Cdp([string]$method, [hashtable]$params = @{}) {
    $id = ++$script:cdpId
    $bytes = [Text.Encoding]::UTF8.GetBytes((@{ id = $id; method = $method; params = $params } | ConvertTo-Json -Depth 8 -Compress))
    $cancel = [Threading.CancellationTokenSource]::new(90000).Token
    $null = $script:ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, $cancel).GetAwaiter().GetResult()
    $buffer = [byte[]]::new(65536)
    while ($true) {
        $message = [IO.MemoryStream]::new()
        do {
            $r = $script:ws.ReceiveAsync([ArraySegment[byte]]::new($buffer), $cancel).GetAwaiter().GetResult()
            $message.Write($buffer, 0, $r.Count)
        } until ($r.EndOfMessage)
        $reply = [Text.Encoding]::UTF8.GetString($message.ToArray()) | ConvertFrom-Json -AsHashtable
        if ($reply.ContainsKey('method')) {
            if ($reply.method -eq 'Runtime.exceptionThrown') { $script:pageErrors.Add($reply.params.exceptionDetails.text) }
            if ($reply.method -eq 'Log.entryAdded' -and $reply.params.entry.level -eq 'error') { $script:pageErrors.Add($reply.params.entry.text) }
            continue
        }
        if ($reply.id -ne $id) { continue }
        if ($reply.ContainsKey('error')) { throw "$method failed: $($reply.error.message)" }
        return $reply.result
    }
}
function Invoke-Js([string]$code) {
    $r = Invoke-Cdp 'Runtime.evaluate' @{ expression = $code; awaitPromise = $true; returnByValue = $true }
    if ($r.ContainsKey('exceptionDetails')) { throw "page script failed: $($r.exceptionDetails.exception.description)" }
    if ($r.result.ContainsKey('value')) { $r.result.value }
}
function Save-Page([string]$name) {
    $shot = Invoke-Cdp 'Page.captureScreenshot' @{ format = 'png' }
    [IO.File]::WriteAllBytes((Join-Path $Out "$name.png"), [Convert]::FromBase64String($shot.data))
}
# Shared by every check that drives the page. `idle` means nothing is loading, saving or waiting to be drawn.
$pageTools = @'
globalThis.gui = {
  sleep: ms => new Promise(done => setTimeout(done, ms)),
  async idle() {
    for (let i = 0; i < 1200; i++) {
      await gui.sleep(50);
      if (state && !drawing && !log.busy && ![...ops.values(), ...cache.values()].some(one => one.busy)) return;
    }
    throw new Error('the page never became idle: ' + JSON.stringify([...ops]));
  },
  async open(where) { location.hash = '#/' + where; await gui.sleep(50); await gui.idle(); },
  button(text) {
    const found = [...document.querySelectorAll('button')].filter(one => one.textContent === text);
    if (!found.length) throw new Error('no button ' + text);
    return found.at(-1);
  },
  async click(target) { (typeof target === 'string' ? gui.button(target) : target).click(); await gui.idle(); },
  fill(selector, value) {
    const field = [...document.querySelectorAll(selector)].at(-1);
    if (!field) throw new Error('no field ' + selector);
    field.focus();
    field.value = value;
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  },
  async addChannel(url, name) {
    await gui.open('channels');
    document.getElementById('add').click();
    await gui.sleep(100);
    gui.fill('dialog [name=url]', url);
    gui.fill('dialog [name=key]', 'mock-upstream-key');
    if (name) gui.fill('dialog [name=name]', name);
    document.querySelector('dialog form').requestSubmit();
    await gui.idle();
  },
  // Widest thing that does not fit. Tables inside .scroll count only when `strict`, but a switch must always be in sight.
  overflow(strict) {
    const inside = strict ? [...document.querySelectorAll('#main .scroll')].map(one => one.scrollWidth - one.clientWidth) : [];
    return Math.max(0, main.scrollWidth - main.clientWidth, document.documentElement.scrollWidth - innerWidth, ...inside, ...[...document.querySelectorAll('#main .switch')].map(one => one.getBoundingClientRect().right - innerWidth), ...[...document.querySelectorAll('dialog')].map(one => one.scrollWidth - one.clientWidth));
  },
  errors() { return [...faults.values(), ...[...ops.values()].map(one => one.error), ...[...cache.values()].map(one => one.error)].filter(Boolean); },
  // Text under 4.5:1 against what is painted behind it (3:1 when large), and controls without a name.
  faultsInLooks() {
    const parse = text => (text.match(/[\d.]+/g) || [0, 0, 0, 0]).map(Number);
    const over = (top, under) => [0, 1, 2].map(i => top[i] * (top[3] ?? 1) + under[i] * (1 - (top[3] ?? 1)));
    const light = color => color.slice(0, 3).map(v => v / 255).map(v => v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4).reduce((all, v, i) => all + v * [0.2126, 0.7152, 0.0722][i], 0);
    const behind = node => {
      const layers = [];
      for (let one = node; one; one = one.parentElement) {
        const color = parse(getComputedStyle(one).backgroundColor);
        if (color[3] === 0) continue;
        layers.push(color);
        if (color[3] === undefined || color[3] === 1) break;
      }
      return layers.reverse().reduce((under, top) => over(top, under), [255, 255, 255]);
    };
    const root = document.querySelector('dialog:last-of-type') || document.body;
    const found = [];
    for (const node of root.querySelectorAll('*')) {
      if (!node.checkVisibility() || node.closest('svg, [disabled]')) continue;
      if ([...node.childNodes].some(one => one.nodeType === 3 && one.data.trim())) {
        const style = getComputedStyle(node), under = behind(node), size = parseFloat(style.fontSize);
        const [a, b] = [light(over(parse(style.color), under)), light(under)].sort((x, y) => y - x);
        const ratio = (a + 0.05) / (b + 0.05);
        if (ratio < (size >= 24 || (size >= 18.6 && style.fontWeight >= 700) ? 3 : 4.5)) found.push(ratio.toFixed(2) + ' ' + node.tagName + '.' + node.className + ' ' + node.textContent.slice(0, 20));
      }
      if (node.matches('button, a[href], input, select, textarea') && !(node.getAttribute('aria-label') || node.textContent.trim() || node.labels?.length)) found.push('no name: ' + node.outerHTML.slice(0, 80));
    }
    return [...new Set(found)];
  },
};
localStorage.setItem('lang', 'zh');
setLanguage();
draw();
'@
function Use-PageTools { Invoke-Js $pageTools | Out-Null; Invoke-Js 'gui.idle()' | Out-Null }
$pages = [ordered]@{ channels = 'channels'; requests = 'requests'; overview = 'overview'; setup = 'connect' }
function Measure-Load([string]$label, $p) {
    # Taken from the page's own clock, so the script's polling is not in the number.
    $end = Invoke-Js "performance.timeOrigin + performance.getEntriesByType('resource').find(e => e.name.endsWith('/api/state')).responseEnd"
    $start = [DateTimeOffset]::new($p.StartTime).ToUnixTimeMilliseconds()
    $numbers["$label start to page showing data ms"] = [math]::Round($end - $start)
    $numbers["$label start to page navigation ms"] = [math]::Round((Invoke-Js 'performance.timeOrigin') - $start)
}
function Close-Page {
    if ($script:ws) { $script:ws.Dispose(); $script:ws = $null }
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
                {"currency": "CNY", "total_balance": "480.38"}, {"currency": "USD", "total_balance": "0.00"}]})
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
    Section 'first run' {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $app = Start-App
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        $first = Invoke-Gateway GET '/'
        $numbers['cold start to first answered request ms (first ever run)'] = $clock.ElapsedMilliseconds
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Check '1 window appears' ([Win]::IsWindowVisible($hwnd) -and $first.status -eq 200) "title '$([Win]::Title($hwnd))'"
        Show-OnTop $hwnd
        Connect-Page
        Measure-Load 'first ever run:' $app
        Check '1 WebView2 loads the page' ((Invoke-Js 'document.title') -eq 'elainahub' -and @(Get-WebViews).Count -gt 0) "$(@(Get-WebViews).Count) msedgewebview2 processes"
        $icon = [Win+NotifyIconId]::new(); $icon.cbSize = [Runtime.InteropServices.Marshal]::SizeOf($icon); $icon.hWnd = $hwnd; $icon.uID = 1
        $rect = [Win+RECT]::new()
        $hr = [Win]::Shell_NotifyIconGetRect([ref]$icon, [ref]$rect)
        Check '2 tray icon registered' ($hr -eq 0) ('HRESULT 0x{0:X8}' -f $hr)
        Use-PageTools
        foreach ($page in 'overview', 'channels', 'models', 'requests', 'plugins', 'connect') {
            Invoke-Js "gui.open('$page')" | Out-Null
            Save-Page "empty-$page"
        }
        $bad = Invoke-Js "gui.open('channels').then(() => gui.errors().join(' | '))"
        Check '1 every page works with nothing in it' ($bad -eq '') $bad

        Invoke-Js @'
(async () => {
  document.getElementById('add').click();
  await gui.sleep(100);
  gui.fill('dialog [name=url]', 'http://127.0.0.1:9400');
  gui.fill('dialog [name=key]', 'mock-upstream-key');
  await gui.click('只检测');
})()
'@ | Out-Null
        [void](Wait-Until -what 'discovery to finish' -ms 60000 -test { Invoke-Js "document.querySelector('dialog').textContent.includes('检测结果')" })
        Save-Page 'dialog-discovered'
        Invoke-Js "gui.click('添加')" | Out-Null
        [void](Wait-Until -what 'the saved channel row' -test { Invoke-Js "!document.querySelector('dialog') && state.channels.length === 1" })
        Check '1 channel added from address and key only' $true "name '$(Invoke-Js 'state.channels[0].name')', $(Invoke-Js 'state.channels[0].discovery.models.length') models"

        Invoke-Js "gui.addChannel('http://127.0.0.1:9401', 'deepseek')" | Out-Null
        $script:key = Invoke-Js "keyOf('default')"
        $codes = foreach ($i in 1..12) { (Invoke-Chat $script:key $(if ($i % 5 -eq 0) { 'gpt-6-sol' } else { 'gpt-6.2-sol' })).status }
        $codes += (Invoke-Chat $script:key 'deepseek-v4-flash').status
        Check '1 requests go through the gateway' ($codes -contains 200) "statuses $($codes -join ' ')"

        foreach ($page in $pages.Keys) {
            Invoke-Js "gui.open('$($pages[$page])')" | Out-Null
            Start-Sleep -Milliseconds 800
            $shown = Invoke-Js "document.querySelector('#page h1')?.checkVisibility() && document.querySelector('#nav [aria-current]').hash === '#/$($pages[$page])'"
            $overflow = Invoke-Js 'gui.overflow(true)'
            Check "1 page $page" ($shown -and $overflow -le 0) "horizontal overflow $overflow px at $(Invoke-Js 'innerWidth') x $(Invoke-Js 'innerHeight')"
            Save-Page "page-$page"
            Save-Screen "window-$page" $hwnd
        }
        foreach ($tab in 'models', 'watch', 'settings') {
            Invoke-Js "gui.open('channels/' + state.channels[0].id + '/$tab')" | Out-Null
            Save-Page "channel-$tab"
        }
        Invoke-Js "gui.open('requests').then(() => gui.click(document.querySelector('.vrow')))" | Out-Null
        [void](Wait-Until -what 'the request detail' -test { Invoke-Js "!!document.querySelector('dialog .try')" })
        Save-Page 'request-detail'
        Invoke-Js "document.querySelector('dialog').close()" | Out-Null
        [void](Wait-Until -what 'the list after the detail closes' -test { Invoke-Js "location.hash === '#/requests' && !document.querySelector('dialog')" })
        Invoke-Js "gui.open('channels')" | Out-Null
        $bad = Invoke-Js "gui.errors().join(' | ')"
        Check '1 no script errors on the page' ($script:pageErrors.Count -eq 0 -and $bad -eq '') (@($script:pageErrors) + $bad -join ' | ')

        Close-Page
        $clock.Restart()
        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        $exited = $app.WaitForExit(3000)
        $numbers['WM_CLOSE to process exit ms'] = $clock.ElapsedMilliseconds
        Check '2 WM_CLOSE exits within 3 s' ($exited -and $app.ExitCode -eq 0) "$($clock.ElapsedMilliseconds) ms"
        Check '2 port is free after exit' (Test-PortFree)
        [void](Wait-Until -what 'WebView2 to exit' -test { @(Get-WebViews).Count -eq 0 })

        $app = Start-App
        [void](Wait-Until -what 'the port' -test { Test-Listening })
        $models = (Invoke-Gateway GET '/v1/models' $null $script:key).text | ConvertFrom-Json
        Check '2 restart keeps the channels' (@($models.data.id) -contains 'gpt-6.2-sol' -and @($models.data.id) -contains 'deepseek-v4-flash') "$(@($models.data).Count) models listed"
    }

    Section 'tray' {
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Show-OnTop $hwnd
        Connect-Page
        Measure-Load 'warm:' $app
        Use-PageTools
        Invoke-Js "gui.open('connect/settings')" | Out-Null
        Invoke-Js "document.querySelector('#page [role=switch]').click(); gui.idle().then(() => gui.click('保存'))" | Out-Null
        [void](Wait-Until -what 'close_to_tray to be saved' -test { Invoke-Js 'state.close_to_tray === true' })
        Close-Page
        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the window to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        $clock = [Diagnostics.Stopwatch]::StartNew()
        [void](Wait-Until -what 'the WebView2 processes to exit' -test { @(Get-WebViews).Count -eq 0 })
        Check '2 tray: WebView2 processes gone' $true "$($clock.ElapsedMilliseconds) ms after hiding"
        $answer = Invoke-Chat $script:key
        Check '2 tray: gateway still answers' (-not $app.HasExited -and $answer.status -eq 200) "status $($answer.status)"

        $second = Start-App
        $done = $second.WaitForExit(8000)
        [void](Wait-Until -what 'the window to come back' -test { [Win]::IsWindowVisible($hwnd) })
        Connect-Page
        Check '2 second launch brings the same window back' ($done -and $second.ExitCode -eq 0 -and (Get-Window $app) -eq $hwnd) "second process exit $($second.ExitCode), hwnd unchanged, page reloaded"
        Save-Screen 'window-reopened' $hwnd
        Close-Page

        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the window to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        [void][Win]::PostMessage($hwnd, $TRAY, 0, $WM_LBUTTONUP)
        [void](Wait-Until -what 'the window after a tray click' -test { [Win]::IsWindowVisible($hwnd) })
        Connect-Page
        Check '2 tray left click opens the window' $true
        Close-Page

        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the window to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        [void][Win]::PostMessage($hwnd, $TRAY, 0, $WM_RBUTTONUP)
        $menu = Wait-Until -what 'the tray menu' -test { $m = [Win]::Windows($app.Id, '#32768'); if ($m.Count) { $m[0] } }
        Start-Sleep -Milliseconds 300
        Save-Screen 'tray-menu' $menu
        foreach ($vk in $VK_DOWN, $VK_DOWN, $VK_RETURN) { [void][Win]::PostMessage($hwnd, $WM_KEYDOWN, $vk, 0); Start-Sleep -Milliseconds 100 }
        $exited = $app.WaitForExit(3000)
        Check '2 tray menu exit' ($exited -and $app.ExitCode -eq 0 -and (Test-PortFree)) "exited $exited, port free $(Test-PortFree)"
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
        Set-DebugPort $true
        New-Item -ItemType Directory -Force (Join-Path $Data 'plugins') | Out-Null
        Copy-Item $Plugin (Join-Path $Data 'plugins\sample.dll')
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Connect-Page
        $enabled = Invoke-Js @'
(async () => {
  const all = await api('GET', 'plugins');
  const one = all.items.find(p => p.id === 'sample');
  return JSON.stringify(await api('POST', 'plugins/sample/enable', { sha256: one.sha256 }));
})()
'@
        Check '6 the plugin file runs' (($enabled | ConvertFrom-Json).stopped -eq '') $enabled
        # Sent while another program has the focus and our window is hidden, which is when a notification matters.
        $other = Start-Process notepad -PassThru
        $script:started.Add($other)
        $front = Wait-Until -what 'the other program in front' -test {
            $other.Refresh()
            if ($other.MainWindowHandle -ne 0) { [void][Win]::SetForegroundWindow($other.MainWindowHandle) }
            $f = [Win]::GetForegroundWindow()
            if ($f -ne 0 -and $f -ne $hwnd) { $f }
        }
        Invoke-Js "setTimeout(() => api('POST', 'plugins/sample/action/notify', { from: 'gui test' }), 1500); true" | Out-Null
        $moved = $false
        $toasts = ''
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($clock.ElapsedMilliseconds -lt 10000 -and $toasts -notmatch 'gui test') {
            if ([Win]::GetForegroundWindow() -eq $hwnd) { $moved = $true }
            $toasts = Get-Toasts
        }
        Start-Sleep 1
        if ([Win]::GetForegroundWindow() -eq $hwnd) { $moved = $true }
        $bmp = [Drawing.Bitmap]::new(1920, 1080)
        $g = [Drawing.Graphics]::FromImage($bmp)
        try { $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size) } finally { $g.Dispose() }
        $bmp.Save((Join-Path $Out 'notification.png')); $bmp.Dispose()
        Check '6 the system got the notification' ($toasts -match '样例通知' -and $toasts -match 'gui test') "$toasts"
        Check '6 it did not take the focus' (-not $moved) "front window before $front, after $([Win]::GetForegroundWindow()), ours $hwnd '$([Win]::Title($hwnd))'"
        # The later sections measure the app without plugins.
        Invoke-Js "api('POST', 'plugins/sample/disable', {})" | Out-Null
        Close-Page
        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the window to hide' -test { -not [Win]::IsWindowVisible($hwnd) })
        [void][Win]::PostMessage($hwnd, $TRAY, 0, $NIN_BALLOONUSERCLICK)
        [void](Wait-Until -what 'the window after a click on it' -test { [Win]::IsWindowVisible($hwnd) })
        Check '6 clicking it opens the window' $true
        Stop-App
        Remove-Item (Join-Path $Data 'plugins') -Recurse -Force
    }

    Section 'start-up time and memory' {
        Close-Page
        # Measured without the DevTools port, as users run it. close_to_tray is still on from the tray section.
        Set-DebugPort $false
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Measure-Memory 'window open' $app
        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the WebView2 processes to exit' -test { @(Get-WebViews).Count -eq 0 })
        Measure-Memory 'hidden in tray' $app
        Stop-App
        foreach ($mode in 'window', 'headless') {
            $times = foreach ($i in 1..5) {
                [void](Wait-Until -what 'the port to be free' -test { -not (Test-Listening) -and @(Get-WebViews).Count -eq 0 })
                $clock = [Diagnostics.Stopwatch]::StartNew()
                $app = if ($mode -eq 'window') { Start-App } else { Start-App $Exe @('--headless', '--data', (Join-Path $env:RUNNER_TEMP 'headless-data')) }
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
        Check '3 memory and start-up time measured' $true
    }

    function Get-Renderer { Get-WebViews | Where-Object CommandLine -like '*--type=renderer*' | Select-Object -First 1 }
    function Get-Browser { Get-WebViews | Where-Object CommandLine -notlike '*--type=*' | Select-Object -First 1 }
    function Stop-WebView($which, $p) {
        Close-Page
        $old = (& $which).ProcessId
        Stop-Process -Id $old -Force
        $old
    }
    function Wait-Dialog($p) {
        Wait-Until -what 'a message box' -ms 20000 -test { $d = [Win]::Windows($p.Id, '#32770'); if ($d.Count) { $d[0] } }
    }

    Section 'window behaviour' {
        Set-DebugPort $true
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Show-OnTop $hwnd
        Connect-Page

        [void][Win]::PostMessage($hwnd, [Win]::RegisterWindowMessage('TaskbarCreated'), 0, 0)
        Start-Sleep -Milliseconds 800
        $icon = [Win+NotifyIconId]::new(); $icon.cbSize = [Runtime.InteropServices.Marshal]::SizeOf($icon); $icon.hWnd = $hwnd; $icon.uID = 1
        $rect = [Win+RECT]::new()
        Check '5 TaskbarCreated with the icon present is harmless' ([Win]::Title($hwnd) -eq 'elainahub' -and [Win]::Shell_NotifyIconGetRect([ref]$icon, [ref]$rect) -eq 0) "title '$([Win]::Title($hwnd))'"

        [void][Win]::SetWindowPos($hwnd, [IntPtr]::Zero, 0, 0, 200, 200, 0x0006)
        Start-Sleep -Milliseconds 800
        [void][Win]::GetWindowRect($hwnd, [ref]$rect)
        $size = "$($rect.Right - $rect.Left) x $($rect.Bottom - $rect.Top)"
        Check '5 window has a minimum size' (($rect.Right - $rect.Left) -ge 1000 -and ($rect.Bottom - $rect.Top) -ge 560) "asked for 200 x 200, got $size"
        Use-PageTools
        foreach ($page in $pages.Keys) {
            Invoke-Js "gui.open('$($pages[$page])')" | Out-Null
            $overflow = Invoke-Js 'gui.overflow(true)'
            Check "5 minimum size: page $page" ($overflow -le 0) "horizontal overflow $overflow px at $(Invoke-Js 'innerWidth') px"
            Save-Page "min-$page"
        }

        Invoke-Js "gui.addChannel('http://127.0.0.1:9')" | Out-Null
        $note = Wait-Until -what 'the discovery error' -ms 60000 -test { Invoke-Js "document.querySelector('dialog .note.error div')?.textContent || ''" }
        Check '5 unreachable upstream is explained in the dialog' (Invoke-Js "!gui.button('只检测').disabled && !!gui.button('不检测，直接添加') && document.querySelector('dialog [name=url]').value === 'http://127.0.0.1:9'") $note
        Save-Page 'dialog-error'
        Invoke-Js "document.querySelector('dialog').close()" | Out-Null

        $old = Stop-WebView { Get-Renderer } $app
        [void](Wait-Until -what 'a new renderer' -ms 20000 -test { $r = Get-Renderer; $r -and $r.ProcessId -ne $old })
        Connect-Page
        Check '5 page comes back after its renderer dies' $true
        Start-Sleep -Seconds 31
        $old = Stop-WebView { Get-Browser } $app
        [void](Wait-Until -what 'a new browser process' -ms 20000 -test { $b = Get-Browser; $b -and $b.ProcessId -ne $old })
        Connect-Page
        Check '5 page comes back after the WebView2 browser dies' $true
        [void](Stop-WebView { Get-Renderer } $app)
        $box = Wait-Dialog $app
        Check '5 a second death in a row is reported, not looped' ((Invoke-Gateway GET '/').status -eq 200) "$([Win]::ChildText($box))"
        [void][Win]::PostMessage($box, $WM_CLOSE, 0, 0)
        Start-Sleep -Milliseconds 500
        [void][Win]::PostMessage($hwnd, $TRAY, 0, $WM_LBUTTONUP)
        Connect-Page
        Check '5 tray click reopens the page afterwards' ([Win]::IsWindowVisible($hwnd))
        Close-Page
        Stop-App

        Set-DisplayResolution -Width 1024 -Height 768 -Force | Out-Null
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Start-Sleep -Seconds 3
        [void][Win]::DwmGetWindowAttribute($hwnd, 9, [ref]$rect, 16)
        Check '5 window fits a 1024x768 screen' ($rect.Left -ge 0 -and $rect.Top -ge 0 -and $rect.Right -le 1024 -and $rect.Bottom -le 768) "$($rect.Left),$($rect.Top) to $($rect.Right),$($rect.Bottom)"
        Stop-App
        Set-DisplayResolution -Width 1920 -Height 1080 -Force | Out-Null

        $themes = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
        New-Item $themes -ErrorAction Ignore | Out-Null
        Set-ItemProperty $themes AppsUseLightTheme 0 -Type DWord
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Show-OnTop $hwnd
        Connect-Page
        Start-Sleep -Seconds 1
        Save-Screen 'window-dark' $hwnd
        $dark = Get-CaptionBrightness $hwnd
        Set-ItemProperty $themes AppsUseLightTheme 1 -Type DWord
        # WM_SETTINGCHANGE cannot be posted, only sent.
        $answer = [IntPtr]::Zero
        if ([Win]::SendMessageTimeout($hwnd, 0x1A, 0, 0, 2, 5000, [ref]$answer) -eq [IntPtr]::Zero) { throw 'the window did not take WM_SETTINGCHANGE' }
        Start-Sleep -Seconds 2
        Save-Screen 'window-back-to-light' $hwnd
        $light = Get-CaptionBrightness $hwnd
        Check '5 title bar follows the system theme, live' ($dark -lt 90 -and $light -gt 180) "caption brightness $dark when dark, $light after switching back"
        Close-Page
        Stop-App

        # Separates the cost of a new WebView2 profile from the runner's cold disk on the very first run.
        [void](Wait-Until -what 'WebView2 to exit' -test { @(Get-WebViews).Count -eq 0 })
        Remove-Item (Join-Path $Data 'webview') -Recurse -Force
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Connect-Page
        Measure-Load 'new profile:' $app
        Close-Page
    }

    Section 'interface' {
        New-Item -ItemType Directory -Force (Join-Path $Data 'plugins') | Out-Null
        Copy-Item $Plugin (Join-Path $Data 'plugins\sample.dll')
        $app = Start-App
        $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
        Show-OnTop $hwnd
        Connect-Page
        Use-PageTools
        $script:pageErrors.Clear()

        # Names, models, headers and error bodies from outside are markup here.
        Invoke-Js @'
(async () => {
  globalThis.markup = '<img src=x onerror="globalThis.hacked=1"><script>globalThis.hacked=1</script>';
  await gui.addChannel('http://127.0.0.1:9402', markup);
  const channel = state.channels.find(one => one.name === markup);
  await configure({ [at('upstream', channel.id, 'account', channel.accounts[0].id, 'label')]: markup });
  await api('POST', 'clients', { id: markup.slice(0, 60) });
  await refresh();
  await configure({ [at('model', markup)]: { tier: [{ targets: [{ upstream: channel.id, model: markup }] }] } });
  await gui.idle();
})()
'@ | Out-Null
        $markup = Invoke-Js 'markup'
        $codes = foreach ($model in $markup, 'evil-echo', 'evil-fail') { (Invoke-Chat $script:key $model).status }
        Start-Sleep -Seconds 1

        $plugin = Invoke-Js @'
(async () => {
  await gui.open('plugins/p/sample');
  document.querySelector('#page [role=switch]').click();
  await gui.sleep(200);
  const asked = document.querySelector('dialog').textContent;
  await gui.click('启用');
  gui.fill('[id$="/tag"]', 'from-the-page');
  gui.fill('[id$="/note_ms"]', '1234');
  gui.fill('[id$="/panic"]', 'none');
  await gui.click('加一行');
  gui.fill('.pair input[aria-label$="左边"]', 'a.b/c');
  gui.fill('.pair input[aria-label$="右边"]', 'gpt-6.2-sol');
  await gui.click('保存');
  const saved = state.plugins.find(one => one.id === 'sample');
  await gui.click('数一数');
  const answer = document.querySelector('dialog')?.textContent || document.getElementById('toasts').textContent;
  return { asked: asked.includes(saved.sha256), on: saved.enabled && !saved.stopped, settings: JSON.stringify(saved.settings), answer, errors: gui.errors().join(' | ') };
})()
'@
        Save-Page 'plugin-unknown'
        Check '6 a plugin the page has never heard of works' ($plugin.asked -and $plugin.on -and $plugin.settings -match 'from-the-page' -and $plugin.settings -match '1234' -and $plugin.settings -match 'a.b/c' -and $plugin.answer -and $plugin.errors -eq '') "settings $($plugin.settings); button answered: $($plugin.answer); $($plugin.errors)"
        Invoke-Js "[...document.querySelectorAll('dialog')].forEach(one => one.close())" | Out-Null
        foreach ($i in 1..300) { [void](Invoke-Chat $script:key 'gpt-6.2-sol') }
        foreach ($model in $markup, 'evil-echo', 'evil-fail') { [void](Invoke-Chat $script:key $model) }

        $script:tour = @('overview', 'channels', "channels/$(Invoke-Js 'state.channels.at(-1).id')", "channels/$(Invoke-Js 'state.channels.at(-1).id')/models", "channels/$(Invoke-Js 'state.channels.at(-1).id')/watch", "channels/$(Invoke-Js 'state.channels.at(-1).id')/settings", 'models', 'requests', 'plugins', 'plugins/compare', 'plugins/events', 'connect', 'connect/settings', 'connect/data') + @(Invoke-Js "state.plugins.map(one => 'plugins/p/' + one.id)")
        $layouts = [ordered]@{
            light = @{ width = 1280; height = 800; scale = 1; phone = $false; theme = 'light'; lang = 'zh' }
            dark  = @{ width = 1280; height = 800; scale = 1; phone = $false; theme = 'dark'; lang = 'zh' }
            zoom  = @{ width = 667; height = 420; scale = 1.5; phone = $false; theme = 'light'; lang = 'zh' }
            phone = @{ width = 390; height = 844; scale = 2; phone = $true; theme = 'light'; lang = 'zh' }
            en    = @{ width = 1000; height = 700; scale = 1; phone = $false; theme = 'dark'; lang = 'en' }
        }
        $mine = if ($Part -eq 'looks') { 'light', 'dark', 'zoom' } else { 'phone', 'en' }
        foreach ($name in $mine) {
            $l = $layouts[$name]
            [void](Invoke-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = $l.width; height = $l.height; deviceScaleFactor = $l.scale; mobile = $l.phone })
            [void](Invoke-Cdp 'Emulation.setEmulatedMedia' @{ features = @(@{ name = 'prefers-color-scheme'; value = $l.theme }) })
            Invoke-Js "localStorage.setItem('lang', '$($l.lang)'); setLanguage(); draw()" | Out-Null
            $wide = @(); $looks = @(); $errors = @()
            foreach ($page in $script:tour) {
                Invoke-Js "gui.open('$page')" | Out-Null
                $overflow = Invoke-Js 'gui.overflow(false)'
                if ($overflow -gt 0) { $wide += "$page $overflow px" }
                $looks += @(Invoke-Js 'gui.faultsInLooks()') | Where-Object { $_ } | ForEach-Object { "$page $_" }
                $errors += @(Invoke-Js 'gui.errors()') | Where-Object { $_ } | ForEach-Object { "$page $_" }
                Save-Page "$name-$(($page -replace 'channels/\d+', 'channel') -replace '/', '-')"
            }
            foreach ($dialog in @{ request = "gui.open('requests/' + log.items.find(one => one.status >= 400).id)"; account = "gui.open('channels').then(() => { const c = state.channels.at(-1); accountDialog(c.id, c.accounts[0].id); return gui.idle(); })"; add = "gui.open('channels').then(() => { addChannel(); return gui.idle(); })"; import = "gui.open('channels').then(() => { importDialog(state.channels[0]); return gui.idle(); })"; model = "gui.open('models').then(() => { modelDialog(state.models[0]); return gui.idle(); })" }.GetEnumerator()) {
                if ($dialog.Key -eq 'request') { Invoke-Js "gui.open('requests')" | Out-Null }
                Invoke-Js $dialog.Value | Out-Null
                $overflow = Invoke-Js 'gui.overflow(false)'
                if ($overflow -gt 0) { $wide += "$($dialog.Key) dialog $overflow px" }
                $looks += @(Invoke-Js 'gui.faultsInLooks()') | Where-Object { $_ } | ForEach-Object { "$($dialog.Key) dialog $_" }
                Save-Page "$name-dialog-$($dialog.Key)"
                Invoke-Js "document.querySelector('dialog')?.close(); gui.sleep(100)" | Out-Null
            }
            Check "6 $name : nothing sticks out" ($wide.Count -eq 0) ($wide -join '; ')
            Check "6 $name : text is readable, controls have names" ($looks.Count -eq 0) (($looks | Select-Object -Unique -First 12) -join '; ')
            Check "6 $name : no errors on any page" ($errors.Count -eq 0) (($errors | Select-Object -Unique -First 12) -join '; ')
        }
        if ('en' -in $mine) {
            $missing = Invoke-Js "[...untranslated].join(' | ')"
            Check '6 every text has an English version' ($missing -eq '') $missing
        }
        [void](Invoke-Cdp 'Emulation.clearDeviceMetricsOverride')
        [void](Invoke-Cdp 'Emulation.setEmulatedMedia' @{ features = @() })
        Invoke-Js "localStorage.setItem('lang', 'zh'); setLanguage(); draw()" | Out-Null
        $hacked = Invoke-Js "globalThis.hacked === undefined && !document.querySelector('#page img, dialog img, #page script, dialog script')"
        $seen = Invoke-Js "gui.open('requests').then(() => document.getElementById('log').textContent.includes(markup) || log.items.some(one => one.model === markup))"
        Check '6 markup from outside stays text' ($hacked -and $seen) "sent as a channel, account, client and model name, a header value and an error body; statuses $($codes -join ' ')"
        if ($Part -eq 'looks') { Close-Page; return }

        # The list keeps its place and what was typed while requests arrive.
        $before = Invoke-Js @'
(async () => {
  await gui.open('requests');
  const list = document.getElementById('log');
  while (!log.done && log.items.length < 250) { list.scrollTop = list.scrollHeight; await gui.sleep(100); await gui.idle(); }
  list.scrollTop = 3000;
  await gui.sleep(200);
  const box = list.getBoundingClientRect();
  globalThis.watched = [...list.querySelectorAll('.vrow')].find(one => one.getBoundingClientRect().top > box.top + 60);
  const field = document.querySelector('#page input[type=search]');
  field.focus(); field.value = 'half ty'; field.setSelectionRange(3, 3); field.dispatchEvent(new Event('input', { bubbles: true }));
  await gui.sleep(100);
  return { top: watched.getBoundingClientRect().top, first: log.items[0].id, count: log.items.length };
})()
'@
        foreach ($i in 1..3) { [void](Invoke-Chat $script:key 'gpt-6.2-sol') }
        [void](Wait-Until -what 'the new requests to arrive live' -test { Invoke-Js "log.items.length >= $($before.count) + 3" })
        $after = Invoke-Js @'
(async () => {
  await gui.sleep(300);
  const field = document.querySelector('#page input[type=search]');
  const times = [];
  for (let i = 0; i < 20; i++) { const from = performance.now(); paint(); times.push(performance.now() - from); }
  return { top: watched.isConnected ? watched.getBoundingClientRect().top : -1, typed: field.value, focused: document.activeElement === field, caret: field.selectionStart, rows: document.querySelectorAll('.vrow').length, items: log.items.length, paint: times.sort((a, b) => a - b)[10] };
})()
'@
        Check '6 live requests keep scroll, focus, caret and typed text' ([math]::Abs($after.top - $before.top) -le 1 -and $after.typed -eq 'half ty' -and $after.focused -and $after.caret -eq 3) "row moved $($after.top - $before.top) px, typed '$($after.typed)', focused $($after.focused), caret $($after.caret)"
        Check '6 a long list draws only what is on screen' ($after.items -gt 250 -and $after.rows -lt 80) "$($after.rows) rows drawn for $($after.items) requests"
        $numbers['redraw of the request list ms (median of 20)'] = [math]::Round($after.paint, 2)

        # Keyboard only.
        function Send-Key([string]$key, [int]$code) {
            foreach ($type in 'keyDown', 'keyUp') { [void](Invoke-Cdp 'Input.dispatchKeyEvent' @{ type = $type; key = $key; code = $key; windowsVirtualKeyCode = $code; text = $(if ($type -eq 'keyDown' -and $key -eq 'Enter') { "`r" } else { '' }) }) }
            Invoke-Js 'gui.sleep(80).then(gui.idle)' | Out-Null
        }
        Invoke-Js "gui.open('channels').then(() => { globalThis.order = state.channels.map(one => one.id).join(); document.querySelector('.grip').focus(); })" | Out-Null
        Send-Key 'ArrowDown' 40
        $moved = Invoke-Js "order !== state.channels.map(one => one.id).join() && document.activeElement.matches('.grip')"
        Invoke-Js "document.activeElement.blur(); document.querySelector('#nav a[href*=requests]').focus()" | Out-Null
        Send-Key 'Enter' 13
        Invoke-Js "document.querySelector('.vrow').focus()" | Out-Null
        Send-Key 'Enter' 13
        $opened = Invoke-Js "!!document.querySelector('dialog[open]')"
        Send-Key 'Escape' 27
        $closed = Invoke-Js "!document.querySelector('dialog')"
        $focused = 0
        Invoke-Js "gui.open('connect/settings').then(() => { document.querySelector('#nav a').focus(); globalThis.reached = new Set(); })" | Out-Null
        foreach ($i in 1..30) { Send-Key 'Tab' 9; Invoke-Js 'reached.add(document.activeElement)' | Out-Null }
        $focused = Invoke-Js "[...document.querySelectorAll('#page button:not([disabled]), #page input, #page select, #page textarea, #page a')].filter(one => one.checkVisibility() && !reached.has(one)).length"
        Check '6 usable with the keyboard alone' ($moved -and $opened -and $closed -and $focused -eq 0) "reordered $moved, detail opened $opened, Esc closed it $closed, controls Tab cannot reach: $focused"

        # A failure is said where it happened, and a lost connection is said too.
        $refused = Invoke-Js @'
(async () => {
  await gui.open('connect/settings');
  gui.fill('[id$="/server/listen"]', 'nonsense');
  await gui.idle();
  await gui.click('保存');
  const note = document.querySelector('form .note.error');
  return { note: note?.textContent || '', kept: document.querySelector('[id$="/server/listen"]').value };
})()
'@
        Check '6 a refused change is explained and keeps what was typed' ($refused.note -match 'IP' -and $refused.kept -eq 'nonsense') $refused.note
        Save-Page 'form-refused'

        # The phone key opens the page until it is revoked. Hidden header values survive an edit and cannot be saved as dots.
        $phone = Invoke-Js @'
(async () => {
  const press = async text => { gui.button(text).click(); await gui.sleep(100); };
  const status = key => fetch('/api/state', { headers: { 'x-elaina-admin': key } }).then(reply => reply.status);
  await gui.open('connect/settings');
  await press('生成手机口令');
  await gui.click('生成');
  const { key, addresses } = cache.get('phone').data;
  const made = await status(key);
  const row = () => [...document.querySelectorAll('#page li .row')].find(one => one.firstChild.textContent === addresses[0]).querySelector('button');
  await gui.click(row());
  return { key, made, allowed: state.allowed_hosts.includes(addresses[0]), link: row().textContent === '复制链接' && !row().disabled };
})()
'@
        Save-Page 'phone-key'
        $gone = Invoke-Js "(async () => { gui.button('作废').click(); await gui.sleep(100); await gui.click('作废'); return fetch('/api/state', { headers: { 'x-elaina-admin': '$($phone.key)' } }).then(reply => reply.status); })()"
        Check '6 a phone key works until it is revoked' ($phone.made -eq 200 -and $phone.allowed -and $phone.link -and $gone -eq 403) "made $($phone.made), address allowed $($phone.allowed), link $($phone.link), revoked $gone"
        $headers = Invoke-Js @'
(async () => {
  const channel = state.channels.at(-1), id = channel.accounts[0].id;
  const path = at('upstream', channel.id, 'account', id, 'headers');
  const now = () => state.channels.at(-1).accounts[0].headers;
  const pairs = () => document.getElementById('headers' + id + path);
  const set = async (index, value) => {
    const field = pairs().querySelectorAll('input')[index];
    field.value = value;
    field.dispatchEvent(new Event('input', { bubbles: true }));
    await gui.sleep(60);
  };
  const save = async () => { pairs().closest('form').querySelector('button.primary').click(); await gui.idle(); };
  await configure({ [path]: { 'x-one': 'first-hidden-value-1234' } });
  accountDialog(channel.id, id);
  await gui.idle();
  pairs().closest('details').open = true;
  [...pairs().querySelectorAll('button')].at(-1).click();
  await gui.sleep(100);
  await set(2, 'x-two');
  await set(3, 'second-hidden-value-5678');
  await save();
  const kept = now();
  await set(0, 'x-renamed');
  await save();
  return { one: kept['x-one'], two: kept['x-two'], note: pairs().closest('form').querySelector('.note.error')?.textContent || '', after: Object.keys(now()).join() };
})()
'@
        Save-Page 'headers-refused'
        Check '6 extra headers keep their hidden values' ($headers.one -match '1234$' -and $headers.two -match '5678$' -and $headers.note -match 'x-renamed' -and $headers.after -eq 'x-one,x-two') "kept '$($headers.one)' and '$($headers.two)', then: $($headers.note)"
        Invoke-Js "document.querySelector('dialog').close(); drafts.clear(); gui.sleep(100)" | Out-Null
        [void](Invoke-Cdp 'Network.enable')
        [void](Invoke-Cdp 'Network.emulateNetworkConditions' @{ offline = $true; latency = 0; downloadThroughput = -1; uploadThroughput = -1 })
        Invoke-Js "stream.abort(); gui.sleep(300).then(() => { location.hash = '#/connect/data'; return gui.sleep(6500); })" | Out-Null
        $said = Invoke-Js "document.getElementById('main').textContent"
        Save-Page 'offline'
        [void](Invoke-Cdp 'Network.emulateNetworkConditions' @{ offline = $false; latency = 0; downloadThroughput = -1; uploadThroughput = -1 })
        $back = Wait-Until -what 'the page to reconnect' -ms 20000 -test { Invoke-Js "online && !document.querySelector('#notices .note.error')" }
        Check '6 a lost connection is shown and mends itself' ($said -match '正在重连' -and $said -match '连不上 elainahub' -and $back)
        Close-Page
    }

    Section 'start-up problems still open the window' {
        Set-DebugPort $true
        function Test-StartBanner([string]$name, [string]$expect) {
            $app = Start-App
            $hwnd = Wait-Until -what 'the window' -test { Get-Window $app }
            Connect-Page
            $text = Wait-Until -what 'a banner' -test { Invoke-Js "document.getElementById('notices').textContent" }
            Check $name ([Win]::IsWindowVisible($hwnd) -and $text -match $expect) $text
            Close-Page
            Stop-App
            [void](Wait-Until -what 'WebView2 to exit' -test { @(Get-WebViews).Count -eq 0 })
        }
        $blocker = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
        $blocker.Start()
        try { Test-StartBanner '5 occupied port still opens the window, with a banner' '8417' }
        finally { $blocker.Stop() }

        $config = Join-Path $Data 'config.toml'
        $saved = [IO.File]::ReadAllBytes($config)
        [IO.File]::WriteAllText($config, '{')
        try {
            Test-StartBanner '5 damaged config still opens the window, with a banner' 'config.toml'
            Check '5 damaged config is left for the user' ([IO.File]::ReadAllText($config) -eq '{')
        }
        finally { [IO.File]::WriteAllBytes($config, $saved) }

        Set-DebugPort $false
        function Test-StartError([string]$name, [string]$expect) {
            $app = Start-App
            $box = Wait-Dialog $app
            $text = [Win]::ChildText($box)
            [void][Win]::PostMessage($box, $WM_CLOSE, 0, 0)
            $exited = $app.WaitForExit(5000)
            Check $name ($text -match $expect) "exited $exited; $($text.Trim())"
            Stop-App
        }
        $folder = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge\WebView2\BrowserExecutableFolder'
        New-Item $folder -Force | Out-Null
        Set-ItemProperty $folder -Name 'elainahub.exe' -Value 'C:\no-webview2-here'
        try { Test-StartError '5 missing WebView2 runtime is explained' 'WebView2|界面' }
        finally { Remove-Item $folder -Recurse }
    }

    Section 'installer' {
        Set-DebugPort $true
        $app = $null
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
        $version = (Get-ItemProperty $uninstallKey).DisplayVersion
        Check '4 silent per-user install' ($code -eq 0 -and (Test-Path $installed) -and (Test-Path $menuLink) -and (Test-Path $deskLink) -and $version -eq '0.0.1') "exit $code, version $version, files, both shortcuts, HKCU entry"

        [void](Start-Process $menuLink)
        $app = Wait-Until -what 'the installed app' -test { Get-Process elainahub -ErrorAction Ignore | Where-Object Path -eq $installed | Select-Object -First 1 }
        $null = $app.Handle
        $script:started.Add($app)
        $hwnd = Wait-Until -what 'its window' -test { Get-Window $app }
        Connect-Page
        Check '4 installed app starts from the Start menu' ([Win]::IsWindowVisible($hwnd)) "$($app.Path)"
        Close-Page
        # close_to_tray is still on from the tray section: the hardest case for an upgrade.
        [void][Win]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
        [void](Wait-Until -what 'the window to hide' -test { -not [Win]::IsWindowVisible($hwnd) })

        $code = Invoke-Setup $Upgrade 'upgrade.log'
        $version = (Get-ItemProperty $uninstallKey).DisplayVersion
        $gone = $app.WaitForExit(3000)
        Check '4 upgrade over a running instance' ($code -eq 0 -and $gone -and $version -eq '0.0.2') "exit $code, old process exited $gone with $($app.ExitCode), version $version"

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
        Check '4 upgrade over a headless instance' ($code -eq 0 -and $gone -and (Get-ItemProperty $uninstallKey).DisplayVersion -eq '0.0.2') "exit $code, old process exited $gone$(if ($gone) { " with $($app.ExitCode)" })"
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
    Set-DebugPort $false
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
