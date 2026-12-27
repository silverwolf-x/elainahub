# Compares the WebView2 build with the NSH prototype on the same desktop. It takes over the screen, so it only runs on CI.
param(
    [Parameter(Mandatory)][string]$Web,
    [Parameter(Mandatory)][string]$Nsh,
    [Parameter(Mandatory)][string]$Out,
    [ValidateSet('measure', 'ime')][string]$Mode = 'measure',
    [int]$Runs = 10
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'nsh.ps1 takes over the desktop; run it only on a CI runner.' }

$exes = [ordered]@{ web = (Resolve-Path $Web).Path; nsh = (Resolve-Path $Nsh).Path }
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$Port = 8417
$Data = Join-Path $env:LOCALAPPDATA 'elainahub'
$Themes = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
$SettleSeconds = 8
$IdleSeconds = 10

Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
public class Paint { public double Window = -1, Content = -1, Data = -1; public IntPtr Hwnd; }
public static class Ui {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Explicit)] struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public KEYBDINPUT ki; [FieldOffset(8)] public MOUSEINPUT mi; }
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr result);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern uint RegisterWindowMessage(string name);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd, ref POINT p);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr o);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr o);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr to, int x, int y, int w, int h, IntPtr from, int fx, int fy, uint rop);
    [StructLayout(LayoutKind.Sequential)] struct BITMAPINFOHEADER { public int size, width, height; public short planes, bits; public int compression, sizeImage, xppm, yppm, used, important, pad; }
    [DllImport("gdi32.dll")] static extern IntPtr CreateDIBSection(IntPtr dc, ref BITMAPINFOHEADER info, uint usage, out IntPtr bits, IntPtr section, uint offset);
    [DllImport("user32.dll")] static extern int GetDisplayConfigBufferSizes(uint flags, out uint paths, out uint modes);
    [DllImport("user32.dll")] static extern int QueryDisplayConfig(uint flags, ref uint paths, byte[] path, ref uint modes, byte[] mode, IntPtr topology);
    [DllImport("user32.dll")] static extern int DisplayConfigGetDeviceInfo(byte[] packet);
    [DllImport("user32.dll")] static extern int DisplayConfigSetDeviceInfo(byte[] packet);

    public static string ClassOf(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint p; GetWindowThreadProcessId(h, out p);
            if (p != pid || !ClassOf(h).StartsWith("elainahub-")) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }
    public static string[] VisibleWindows() {
        var all = new List<string>();
        EnumWindows((h, l) => {
            RECT r; uint p;
            if (!IsWindowVisible(h) || !GetWindowRect(h, out r) || r.Right <= r.Left) return true;
            GetWindowThreadProcessId(h, out p);
            all.Add(ClassOf(h) + " pid=" + p + " " + r.Left + "," + r.Top + ".." + r.Right + "," + r.Bottom);
            return true;
        }, IntPtr.Zero);
        return all.ToArray();
    }

    static bool Near(int pixel, int color, int by) {
        return Math.Abs((pixel >> 16 & 255) - (color >> 16 & 255)) <= by && Math.Abs((pixel >> 8 & 255) - (color >> 8 & 255)) <= by && Math.Abs((pixel & 255) - (color & 255)) <= by;
    }
    static int[] Grab(IntPtr hwnd, out int width, out int height) {
        RECT r; GetClientRect(hwnd, out r);
        var at = new POINT(); ClientToScreen(hwnd, ref at);
        width = r.Right; height = r.Bottom;
        if (width <= 0 || height <= 0) return new int[0];
        var info = new BITMAPINFOHEADER { size = 40, width = width, height = -height, planes = 1, bits = 32 };
        IntPtr screen = GetDC(IntPtr.Zero), memory = CreateCompatibleDC(screen), bits;
        IntPtr bitmap = CreateDIBSection(screen, ref info, 0, out bits, IntPtr.Zero, 0);
        IntPtr old = SelectObject(memory, bitmap);
        var pixels = new int[width * height];
        try {
            if (!BitBlt(memory, 0, 0, width, height, screen, at.X, at.Y, 0x00CC0020)) throw new InvalidOperationException("BitBlt failed");
            Marshal.Copy(bits, pixels, 0, pixels.Length);
        } finally { SelectObject(memory, old); DeleteObject(bitmap); DeleteDC(memory); ReleaseDC(IntPtr.Zero, screen); }
        return pixels;
    }
    // Content: the navigation (left 128 x 200) is mostly the page background and holds dark text.
    static bool HasContent(int[] p, int w, int h) {
        if (w < 200 || h < 200) return false;
        int back = 0, dark = 0;
        for (int y = 0; y < 200; y++) for (int x = 0; x < 128; x++) {
            int c = p[y * w + x];
            if (Near(c, 0xf2f1ee, 3)) back++;
            else if ((c >> 16 & 255) + (c >> 8 & 255) + (c & 255) < 360) dark++;
        }
        return back > 128 * 200 * 6 / 10 && dark >= 150;
    }
    // Data: the accent colour of the channel switches; the add button alone is about half of the threshold.
    static bool HasData(int[] p) {
        int accent = 0;
        foreach (int c in p) if (Near(c, 0xb45a2b, 6)) accent++;
        return accent >= 5000;
    }
    public static Paint Watch(long start, uint pid, IntPtr known, int timeout) {
        var seen = new Paint();
        Func<double> now = () => (Stopwatch.GetTimestamp() - start) * 1000.0 / Stopwatch.Frequency;
        while (now() < timeout) {
            if (seen.Window < 0) {
                IntPtr h = known != IntPtr.Zero ? known : Find(pid);
                if (h == IntPtr.Zero || !IsWindowVisible(h)) { Thread.Sleep(1); continue; }
                seen.Window = now(); seen.Hwnd = h;
                SetWindowPos(h, new IntPtr(-1), 0, 0, 0, 0, 0x0013);
            }
            int w, height; var pixels = Grab(seen.Hwnd, out w, out height); double at = now();
            if (seen.Content < 0 && HasContent(pixels, w, height)) seen.Content = at;
            if (seen.Content >= 0 && HasData(pixels)) { seen.Data = at; return seen; }
            Thread.Sleep(1);
        }
        return seen;
    }
    public static Paint Launch(string exe, int timeout, out Process process) {
        var info = new ProcessStartInfo(exe) { UseShellExecute = false };
        long start = Stopwatch.GetTimestamp();
        process = Process.Start(info);
        return Watch(start, (uint)process.Id, IntPtr.Zero, timeout);
    }
    public static Paint Reopen(IntPtr hwnd, int timeout) {
        uint control = RegisterWindowMessage("elainahub.control");
        long start = Stopwatch.GetTimestamp();
        PostMessage(hwnd, control, IntPtr.Zero, IntPtr.Zero);
        return Watch(start, 0, hwnd, timeout);
    }

    static void Send(params INPUT[] inputs) {
        uint sent = SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
        if (sent != inputs.Length) throw new InvalidOperationException("SendInput sent " + sent + ", error " + Marshal.GetLastWin32Error());
    }
    public static void Key(ushort vk, ushort scan) {
        Send(new INPUT { type = 1, ki = new KEYBDINPUT { wVk = vk, wScan = scan } });
        Thread.Sleep(30);
        Send(new INPUT { type = 1, ki = new KEYBDINPUT { wVk = vk, wScan = scan, dwFlags = 2 } });
        Thread.Sleep(120);
    }
    public static void Click(int x, int y) {
        SetCursorPos(x, y); Thread.Sleep(100);
        Send(new INPUT { type = 0, mi = new MOUSEINPUT { dwFlags = 2 } });
        Thread.Sleep(50);
        Send(new INPUT { type = 0, mi = new MOUSEINPUT { dwFlags = 4 } });
        Thread.Sleep(300);
    }

    // The settings app changes the scale with this undocumented packet; there is no public call for it.
    public static string SetScale(int step) {
        uint paths, modes;
        int code = GetDisplayConfigBufferSizes(2, out paths, out modes);
        if (code != 0) return "GetDisplayConfigBufferSizes " + code;
        byte[] path = new byte[paths * 72], mode = new byte[modes * 64];
        code = QueryDisplayConfig(2, ref paths, path, ref modes, mode, IntPtr.Zero);
        if (code != 0 || paths == 0) return "QueryDisplayConfig " + code + ", " + paths + " paths";
        Func<int, int, byte[]> packet = (type, size) => {
            var b = new byte[size];
            BitConverter.GetBytes(type).CopyTo(b, 0); BitConverter.GetBytes(size).CopyTo(b, 4);
            Array.Copy(path, 0, b, 8, 12);
            return b;
        };
        var get = packet(-3, 32);
        code = DisplayConfigGetDeviceInfo(get);
        if (code != 0) return "read scale " + code;
        int min = BitConverter.ToInt32(get, 20), max = BitConverter.ToInt32(get, 28);
        if (step + min > max) return "largest step is " + (max - min);
        var set = packet(-4, 24);
        BitConverter.GetBytes(step + min).CopyTo(set, 20);
        code = DisplayConfigSetDeviceInfo(set);
        return code == 0 ? "" : "set scale " + code;
    }
}
'@
[void][Ui]::SetThreadDpiAwarenessContext(-4)

$WM_CLOSE = 0x10
$raw = [Collections.Generic.List[object]]::new()
$facts = [ordered]@{}
$script:failed = 0
function Add-Number([string]$ui, [string]$measure, [int]$run, [double]$value) {
    $raw.Add([pscustomobject]@{ ui = $ui; measure = $measure; run = $run; value = [math]::Round($value, 2) })
}
function Check([string]$name, [bool]$ok, [string]$evidence = '') {
    $facts[$name] = "$(if ($ok) { 'pass' } else { 'FAIL' }) $evidence"
    if (-not $ok) { $script:failed++ }
    Write-Host "$name : $($facts[$name])"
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
function Test-Listening([int[]]$ports) {
    $live = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners().Port
    -not ($ports | Where-Object { $_ -notin $live })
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
function Test-WebViewGone { -not (Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object CommandLine -like '*elainahub*') }

$script:app = $null
function Stop-App {
    if ($script:app -and -not $script:app.HasExited) { $script:app.Kill($true); [void]$script:app.WaitForExit(5000) }
    $script:app = $null
    Wait-Until -what 'the app to be gone' -test { -not (Test-Listening $Port) -and (Test-WebViewGone) } | Out-Null
}
function Start-Ui([string]$ui) {
    $process = $null
    $paint = [Ui]::Launch($exes[$ui], 20000, [ref]$process)
    $script:app = $process
    if ($paint.Data -lt 0) {
        if ($paint.Hwnd -ne 0) { Save-Screen "no-paint-$ui" }
        throw "$ui did not finish painting: window $($paint.Window), content $($paint.Content), exited $($process.HasExited)"
    }
    $paint
}
function Measure-Tree([string]$ui, [string]$state, [int]$run) {
    Start-Sleep -Seconds $SettleSeconds
    $ids = @((Get-Tree $script:app.Id).ProcessId)
    $live = @(Get-Process -Id $ids -ErrorAction Ignore)
    if (-not $live) { throw "$ui is not running, nothing to measure" }
    $working = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess, WorkingSetPrivate | Where-Object IDProcess -in $ids
    Add-Number $ui "$state private MB" $run (($live | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB)
    Add-Number $ui "$state private working set MB" $run (($working | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB)
    Add-Number $ui "$state processes" $run $live.Count
    if ($run -eq 1) { Write-Host "$ui $state : $(($live | ForEach-Object { '{0}={1:n1}' -f $_.Name, ($_.PrivateMemorySize64 / 1MB) }) -join ', ')" }
}
function Hide-Ui($hwnd) {
    [void][Ui]::PostMessage($hwnd, $WM_CLOSE, 0, 0)
    Wait-Until -what 'the window to hide' -test { -not [Ui]::IsWindowVisible($hwnd) -and (Test-WebViewGone) } | Out-Null
}
function Save-Screen([string]$name) {
    $size = [Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = [Drawing.Bitmap]::new($size.Width, $size.Height)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $bmp.Save((Join-Path $Out "$name.png"))
    $bmp.Dispose()
}
function Save-Window([string]$name, $hwnd) {
    $r = [Ui+RECT]::new()
    [void][Ui]::GetWindowRect($hwnd, [ref]$r)
    $bmp = [Drawing.Bitmap]::new($r.Right - $r.Left, $r.Bottom - $r.Top)
    $g = [Drawing.Graphics]::FromImage($bmp)
    try { $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size) } finally { $g.Dispose() }
    $bmp.Save((Join-Path $Out "$name.png"))
    $bmp.Dispose()
}
function Set-Theme([int]$light, $hwnd) {
    Set-ItemProperty $Themes AppsUseLightTheme $light -Type DWord
    if (-not $hwnd) { return }
    # Windows broadcasts this with "ImmersiveColorSet"; both UIs re-read the registry.
    $name = [Runtime.InteropServices.Marshal]::StringToHGlobalUni('ImmersiveColorSet')
    try {
        $answer = [IntPtr]::Zero
        if ([Ui]::SendMessageTimeout(0xffff, 0x1A, 0, $name, 2, 5000, [ref]$answer) -eq [IntPtr]::Zero) { throw 'WM_SETTINGCHANGE was not taken' }
    } finally { [Runtime.InteropServices.Marshal]::FreeHGlobal($name) }
    Start-Sleep -Seconds 2
}

# ---- gateway HTTP ----
$http = [Net.Http.HttpClient]::new()
$http.Timeout = [TimeSpan]::FromSeconds(60)
function Invoke-Gateway([string]$method, [string]$path, $body, [hashtable]$headers) {
    $req = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($method), "http://127.0.0.1:$Port$path")
    foreach ($h in $headers.GetEnumerator()) { $req.Headers.Add($h.Key, $h.Value) }
    if ($null -ne $body) { $req.Content = [Net.Http.StringContent]::new(($body | ConvertTo-Json -Depth 8 -Compress), [Text.Encoding]::UTF8, 'application/json') }
    $res = $http.Send($req)
    $text = $res.Content.ReadAsStringAsync().Result
    if (-not $res.IsSuccessStatusCode) { throw "$method $path : $([int]$res.StatusCode) $text" }
    $text | ConvertFrom-Json
}
function Send-Chats([int]$count) {
    foreach ($i in 1..$count) {
        $model = if ($i % 3) { 'gpt-6.2-sol' } else { 'deepseek-v4-flash' }
        [void](Invoke-Gateway POST '/v1/chat/completions' @{ model = $model; messages = @(@{ role = 'user'; content = 'hello' }) } @{ Authorization = "Bearer $script:key" })
    }
}

# ---- mock upstream and seed data ----
$mockScript = Join-Path $env:RUNNER_TEMP 'mock_upstream.py'
@'
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
MODELS = (["deepseek-v4-flash", "deepseek-v4-pro"] if PORT == 9401 else
          ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra", "gpt-6.1-sol", "gpt-6-astra", "gpt-6-sol"])

class Mock(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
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
        if self.path not in ("/v1/chat/completions", "/v1/responses"):
            return self.send(404, {"error": {"message": "not found"}})
        if not body:
            return self.send(400, {"error": {"message": "model is required"}})
        usage = {"prompt_tokens": 42, "completion_tokens": 7, "input_tokens": 42, "output_tokens": 7}
        self.send(200, {"model": body.get("model"), "usage": usage, "choices": [{"message": {"content": "hi"}}]})

ThreadingHTTPServer(("127.0.0.1", PORT), Mock).serve_forever()
'@ | Set-Content $mockScript -Encoding utf8
$mocks = foreach ($mockPort in 9400, 9401) {
    Start-Process python -ArgumentList '-I', $mockScript, $mockPort -PassThru -WindowStyle Hidden -RedirectStandardError (Join-Path $Out "mock-$mockPort.log")
}

$script:key = ''
function Initialize-Data {
    $log = Join-Path $env:RUNNER_TEMP 'headless.log'
    $script:app = Start-Process $exes.web -ArgumentList '--headless' -PassThru -RedirectStandardOutput $log
    $null = $script:app.Handle
    $url = Wait-Until -what 'the headless gateway' -test { if ((Get-Content $log -Raw -ErrorAction Ignore) -match '#t=([0-9a-f]+)') { $Matches[1] } }
    $admin = @{ 'x-elaina-admin' = $url }
    foreach ($i in 1..6) {
        $base = "http://127.0.0.1:$(if ($i % 2) { 9400 } else { 9401 })"
        $found = Invoke-Gateway POST '/api/discover' @{ base_url = $base; key = 'mock' } $admin
        [void](Invoke-Gateway POST '/api/channels' @{ name = "渠道 $i"; base_url = $found.base_url; key = 'mock'; discovery = $found } $admin)
    }
    $state = Invoke-Gateway PATCH '/api/settings' @{ close_to_tray = $true } $admin
    $script:key = (Invoke-Gateway GET '/api/state' $null $admin).client_key
    Send-Chats 150
    $script:app.Kill()
    $script:app.WaitForExit()
    $script:app = $null
}

# ---- UI Automation ----
$Auto = [Windows.Automation.AutomationElement]
function Find-Element($hwnd, [string]$name, [string]$type) {
    $kind = [Windows.Automation.ControlType]::$type
    $wanted = [Windows.Automation.AndCondition]::new(
        [Windows.Automation.PropertyCondition]::new($Auto::NameProperty, $name),
        [Windows.Automation.PropertyCondition]::new($Auto::ControlTypeProperty, $kind))
    Wait-Until -what "$type '$name'" -test { $Auto::FromHandle($hwnd).FindFirst('Descendants', $wanted) }
}
function Invoke-Button($hwnd, [string]$name) {
    $button = Find-Element $hwnd $name 'Button'
    Wait-Until -what "'$name' to be enabled" -ms 60000 -test { $button.Current.IsEnabled } | Out-Null
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700
}
function Set-Field($hwnd, [string]$name, [string]$value) {
    (Find-Element $hwnd $name 'Edit').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($value)
}
function Save-Tree([string]$name, $hwnd) {
    # A browser builds its accessibility tree only after a client has asked for it.
    [void]$Auto::FromHandle($hwnd).FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)
    Start-Sleep -Seconds 3
    $lines = foreach ($e in $Auto::FromHandle($hwnd).FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)) {
        try { $c = $e.Current; "$($c.ControlType.ProgrammaticName -replace 'ControlType\.')`t$($c.Name)`tfocusable=$($c.IsKeyboardFocusable)" }
        catch [Windows.Automation.ElementNotAvailableException] { 'gone while it was read' }
    }
    $lines | Set-Content (Join-Path $Out "$name.txt") -Encoding utf8
    @($lines)
}

function Get-Median($values) {
    $sorted = @($values | Sort-Object)
    $half = [math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { $sorted[$half] } else { ($sorted[$half - 1] + $sorted[$half]) / 2 }
}

try {
    Add-Type -AssemblyName System.Windows.Forms
    try { Set-DisplayResolution -Width 1920 -Height 1080 -Force | Out-Null }
    catch { Write-Host "::warning::could not change the display resolution: $($_.Exception.Message)" }
    if (Test-Path $Data) { throw "$Data already exists on this runner" }
    New-Item $Themes -ErrorAction Ignore | Out-Null
    Set-Theme 1 $null
    Wait-Until -what 'the mocks' -test { Test-Listening 9400, 9401 } | Out-Null
    Initialize-Data
    $facts['video adapters'] = (Get-CimInstance Win32_VideoController).Name -join ', '
    $facts['system'] = "$((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version), $((Get-CimInstance Win32_Processor).Name), $([Environment]::ProcessorCount) threads"

    if ($Mode -eq 'measure') {
        # One run of each that is not counted: it creates the WebView2 profile and fills the file cache.
        Section 'warm up' {
            foreach ($ui in $exes.Keys) {
                $paint = Start-Ui $ui
                Add-Number $ui 'first ever start to content ms' 0 $paint.Content
                Send-Chats 30
                Start-Sleep -Seconds 3
                Save-Window "channels-$ui" $paint.Hwnd
                $modules = @(Get-Tree $script:app.Id | ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction Ignore } | ForEach-Object { $_.Modules.ModuleName } | Sort-Object -Unique)
                $facts["$ui graphics modules"] = @($modules | Where-Object { $_ -match '^(d3d|dxgi|d2d1|dcomp|vk_|vulkan|libGLES|nv|ig)' }) -join ', '
                Stop-App
            }
        }
        Section 'start, memory, tray, reopen' {
            foreach ($run in 1..$Runs) {
                $order = @($exes.Keys)
                if ($run % 2 -eq 0) { [array]::Reverse($order) }
                foreach ($ui in $order) {
                    $paint = Start-Ui $ui
                    Add-Number $ui 'start to window ms' $run $paint.Window
                    Add-Number $ui 'start to content ms' $run $paint.Content
                    Add-Number $ui 'start to data ms' $run $paint.Data
                    Send-Chats 12
                    Measure-Tree $ui 'open' $run
                    $before = (Get-Process -Id (Get-Tree $script:app.Id).ProcessId -ErrorAction Ignore | Measure-Object CPU -Sum).Sum
                    Start-Sleep -Seconds $IdleSeconds
                    $after = (Get-Process -Id (Get-Tree $script:app.Id).ProcessId -ErrorAction Ignore | Measure-Object CPU -Sum).Sum
                    Add-Number $ui "idle CPU ms per second" $run (($after - $before) * 1000 / $IdleSeconds)
                    Hide-Ui $paint.Hwnd
                    Measure-Tree $ui 'tray' $run
                    $again = [Ui]::Reopen($paint.Hwnd, 20000)
                    if ($again.Data -lt 0) { throw "$ui did not paint again after the tray" }
                    Add-Number $ui 'tray to content ms' $run $again.Content
                    Add-Number $ui 'tray to data ms' $run $again.Data
                    Stop-App
                }
            }
        }
        Section 'requests page' {
            foreach ($run in 1..[math]::Min($Runs, 5)) {
                foreach ($ui in $exes.Keys) {
                    $hwnd = (Start-Ui $ui).Hwnd
                    Send-Chats 12
                    $r = [Ui+RECT]::new()
                    [void][Ui]::GetWindowRect($hwnd, [ref]$r)
                    # The second navigation entry; a real click, so that no accessibility tree is built.
                    [Ui]::Click($r.Left + 60, $r.Top + 138)
                    Measure-Tree $ui 'requests page' $run
                    if ($run -eq 1) { Save-Window "requests-$ui" $hwnd }
                    Stop-App
                }
            }
        }
        Section 'ten more trips to the tray' {
            foreach ($ui in $exes.Keys) {
                $paint = Start-Ui $ui
                foreach ($trip in 1..10) {
                    Hide-Ui $paint.Hwnd
                    if ([Ui]::Reopen($paint.Hwnd, 20000).Data -lt 0) { throw "$ui trip $trip did not paint" }
                }
                Measure-Tree $ui 'open after 10 trips' 1
                Hide-Ui $paint.Hwnd
                Measure-Tree $ui 'tray after 10 trips' 1
                Stop-App
            }
        }
        Section 'pages driven through UI Automation' {
            $hwnd = (Start-Ui 'nsh').Hwnd
            Send-Chats 30
            Start-Sleep -Seconds 3
            Invoke-Button $hwnd '添加渠道'
            Set-Field $hwnd '地址' 'http://127.0.0.1:9400'
            Set-Field $hwnd '密钥' 'mock'
            Set-Field $hwnd '名称' '界面添加'
            Save-Window 'nsh-dialog' $hwnd
            Invoke-Button $hwnd '自动发现'
            Wait-Until -what 'discovery' -ms 60000 -test { (Find-Element $hwnd '保存' 'Button').Current.IsEnabled } | Out-Null
            Save-Window 'nsh-dialog-discovered' $hwnd
            Invoke-Button $hwnd '保存'
            $names = Wait-Until -what 'the new channel on disk' -test { $n = @((Get-Content (Join-Path $Data 'config.json') -Raw | ConvertFrom-Json).channels.name); if ($n -contains '界面添加') { , $n } }
            Check 'nsh: channel added through the form' $true ($names -join ', ')
            Start-Sleep -Seconds 2
            Save-Window 'nsh-channels-added' $hwnd
            Set-Field $hwnd '按名称筛选渠道' '界面'
            Start-Sleep -Seconds 1
            Save-Window 'nsh-filtered' $hwnd
            Invoke-Button $hwnd '请求'
            Start-Sleep -Seconds 2
            Save-Window 'nsh-requests' $hwnd
            $row = $Auto::FromHandle($hwnd).FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.Name -match 'gpt-6\.2-sol|deepseek' } | Select-Object -First 1
            if (-not $row) { throw 'no request row was found' }
            $row.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
            Start-Sleep -Seconds 1
            Save-Window 'nsh-request-detail' $hwnd
            [void](Save-Tree 'uia-nsh-requests' $hwnd)
            Invoke-Button $hwnd '接入与设置'
            Save-Window 'nsh-settings' $hwnd
            Set-Theme 0 $hwnd
            Save-Window 'nsh-settings-dark' $hwnd
            Invoke-Button $hwnd '渠道'
            Start-Sleep -Seconds 1
            Save-Window 'nsh-channels-dark' $hwnd
            Set-Theme 1 $hwnd
            Save-Window 'nsh-channels-back-to-light' $hwnd
            Check 'nsh: still running after the tour' (-not $script:app.HasExited)
        }
        Section 'accessibility tree' {
            foreach ($ui in $exes.Keys) {
                $hwnd = (Start-Ui $ui).Hwnd
                $lines = Save-Tree "uia-$ui" $hwnd
                $facts["$ui accessibility"] = "$($lines.Count) elements; " + (($lines | ForEach-Object { ($_ -split "`t")[0] } | Group-Object | Sort-Object Count -Descending | Select-Object -First 8 | ForEach-Object { "$($_.Name) $($_.Count)" }) -join ', ')
                $facts["$ui controls without a name"] = @($lines | Where-Object { $_ -match '^(Button|Edit|CheckBox|ListItem)`t`t' }).Count
                Stop-App
            }
        }
        Section 'scale 150%' {
            Set-Theme 1 $null
            $problem = [Ui]::SetScale(2)
            if ($problem) { $facts['scale'] = "could not be changed: $problem"; return }
            Start-Sleep -Seconds 3
            try {
                foreach ($ui in $exes.Keys) {
                    $process = $null
                    $paint = [Ui]::Launch($exes[$ui], 8000, [ref]$process)
                    $script:app = $process
                    if ($paint.Hwnd -eq 0) { throw "$ui showed no window at 150%" }
                    Save-Window "scale-150-$ui" $paint.Hwnd
                    $facts["$ui dpi at 150%"] = [Ui]::GetDpiForWindow($paint.Hwnd)
                    [void][Ui]::SetScale(0)
                    Start-Sleep -Seconds 3
                    Save-Window "scale-back-to-100-$ui" $paint.Hwnd
                    $facts["$ui dpi after going back"] = [Ui]::GetDpiForWindow($paint.Hwnd)
                    Stop-App
                    [void][Ui]::SetScale(2)
                    Start-Sleep -Seconds 3
                }
            }
            finally { [void][Ui]::SetScale(0) }
        }
    }
    else {
        $facts['IME files'] = @(Get-ChildItem "$env:SystemRoot\System32\InputMethod" -Recurse -File -ErrorAction Ignore | Where-Object Name -match 'ChsPinyin|ChsIME|ChtIME' | ForEach-Object Name) -join ', '
        $facts['input methods'] = (Get-WinUserLanguageList | ForEach-Object { "$($_.LanguageTag): $($_.InputMethodTips -join ' ')" }) -join '; '
        $facts['ctfmon'] = @(Get-Process ctfmon -ErrorAction Ignore).Count
        foreach ($ui in $exes.Keys) {
            Section "IME in $ui" {
                $hwnd = (Start-Ui $ui).Hwnd
                Send-Chats 6
                [void][Ui]::SetWindowPos($hwnd, [IntPtr](-1), 300, 60, 0, 0, 0x0001)
                [void][Ui]::SetForegroundWindow($hwnd)
                Start-Sleep -Seconds 2
                $edit = Wait-Until -what 'the filter field' -test { $Auto::FromHandle($hwnd).FindFirst('Descendants', [Windows.Automation.PropertyCondition]::new($Auto::ControlTypeProperty, [Windows.Automation.ControlType]::Edit)) }
                $box = $edit.Current.BoundingRectangle
                $facts["$ui field"] = "$box"
                [Ui]::Click([int]($box.X + 60), [int]($box.Y + $box.Height / 2))
                Start-Sleep -Seconds 2
                $facts["$ui has the foreground"] = [Ui]::GetForegroundWindow() -eq $hwnd
                $shown = [Collections.Generic.List[string]]::new()
                function Save-Step([string]$step) {
                    Start-Sleep -Milliseconds 900
                    Save-Screen "ime-$ui-$step"
                    $value = $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
                    $shown.Add("$step='$value'")
                    [Ui]::VisibleWindows() | Set-Content (Join-Path $Out "ime-$ui-$step-windows.txt") -Encoding utf8
                }
                Save-Step '0-focused'
                # n i h a o as real key events with scan codes.
                foreach ($k in @(0x4E, 0x31), @(0x49, 0x17), @(0x48, 0x23), @(0x41, 0x1E), @(0x4F, 0x18)) { [Ui]::Key($k[0], $k[1]) }
                Save-Step '1-composing'
                [Ui]::Key(0x20, 0x39)
                Save-Step '2-committed'
                foreach ($k in @(0x53, 0x1F), @(0x48, 0x23), @(0x49, 0x17)) { [Ui]::Key($k[0], $k[1]) }
                Save-Step '3-composing-after-text'
                [Ui]::Key(0x1B, 0x01)
                Save-Step '4-cancelled'
                $facts["$ui field text"] = $shown -join ' '
                Check "$ui : nihao becomes 你好" (@($shown)[2] -match '你好') (@($shown)[2])
            }
        }
    }
}
finally {
    Stop-App
    foreach ($m in $mocks) { if (-not $m.HasExited) { $m.Kill() } }
    $log = Join-Path $Data 'nsh.log'
    $facts['nsh.log'] = if (Test-Path $log) { $text = (Get-Content $log -Raw) ?? ''; Copy-Item $log $Out; "$($text.Length) characters" } else { 'none' }
    $raw | ConvertTo-Json | Set-Content (Join-Path $Out 'raw.json') -Encoding utf8
    $facts | ConvertTo-Json | Set-Content (Join-Path $Out 'facts.json') -Encoding utf8
    $lines = @('| measure | WebView2 median (min..max) | NSH median (min..max) | runs |', '|---|---|---|---|')
    foreach ($group in $raw | Group-Object measure) {
        $cells = foreach ($ui in $exes.Keys) {
            $values = @($group.Group | Where-Object ui -eq $ui | ForEach-Object value)
            if ($values) { $s = $values | Measure-Object -Minimum -Maximum; '{0:n1} ({1:n1}..{2:n1})' -f (Get-Median $values), $s.Minimum, $s.Maximum } else { '-' }
        }
        $lines += "| $($group.Name) | $($cells -join ' | ') | $(@($group.Group | Where-Object ui -eq 'nsh').Count) |"
    }
    $lines += '', '| fact | value |', '|---|---|'
    foreach ($k in $facts.Keys) { $lines += "| $k | $("$($facts[$k])" -replace '\|', '/' -replace '\s+', ' ') |" }
    $lines | Set-Content (Join-Path $Out 'results.md') -Encoding utf8
    $lines | Add-Content $env:GITHUB_STEP_SUMMARY -Encoding utf8
    $lines | ForEach-Object { Write-Host $_ }
}
if ($script:failed) { Write-Host "::error::$($script:failed) checks failed"; exit 1 }
