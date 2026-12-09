# start the app on a folder with a task, allow commands for the conversation when it asks, and take a
# picture of its window every few seconds. usage: climbshot.ps1 <out folder> <folder> <task> <model> [total s] [every s]
param([string]$Out, [string]$Folder, [string]$Task, [string]$Model = "claude-opus-5-5", [int]$Total = 300, [int]$Every = 15, [string]$Build = "debug")
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Win {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int how);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint how);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
}
"@
[Win]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force $Out | Out-Null
$exe = "C:\Users\USER\dev\ibexx\app\src-tauri\target\$Build\ibexx-app.exe"
$env:IBEXX_APP_FOLDER = $Folder; $env:IBEXX_APP_TASK = $Task; $env:IBEXX_APP_MODEL = $Model
# the key lives in WSL only. it goes into this process's environment and is never printed.
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key reached this process"; exit 1 }
Add-Type @"
using System;
using System.Text;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public class Tops {
  public delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(Each f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static List<string> All() {
    var found = new List<string>();
    EnumWindows((h, l) => {
      if (IsWindowVisible(h)) {
        var t = new StringBuilder(200); var c = new StringBuilder(100); uint pid;
        GetWindowText(h, t, 200); GetClassName(h, c, 100); GetWindowThreadProcessId(h, out pid);
        if (t.Length > 0) found.Add(pid + "|" + c + "|" + t);
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
$windowsBefore = [Tops]::All()
$windowsSeen = New-Object System.Collections.Generic.HashSet[string]
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 4
$p.Refresh()
$h = $p.MainWindowHandle
if ($h -eq [IntPtr]::Zero) { "no window"; Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; exit 1 }

function Save-Shot([string]$path) {
  $r = New-Object Win+RECT
  [Win]::GetWindowRect($h, [ref]$r) | Out-Null
  $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $dc = $g.GetHdc()
  [Win]::PrintWindow($h, $dc, 2) | Out-Null
  $g.ReleaseHdc($dc)
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}

$started = Get-Date
$next = 20
$sent = 0
while (((Get-Date) - $started).TotalSeconds -lt $Total -and -not $p.HasExited) {
  $t = [int]((Get-Date) - $started).TotalSeconds
  # the app asks before the first command. "2" is its choice "allow commands for this conversation".
  # typed into the message box when nothing is asked, so it is taken out again at once.
  if ($t -lt 150) {
    # a click on an empty part of the transcript brings the window forward and puts the keys in the page.
    # (a tap of alt also brings it forward, but leaves the window in its menu, which eats the next key.)
    $r = New-Object Win+RECT
    [Win]::GetWindowRect($h, [ref]$r) | Out-Null
    [Win]::ShowWindow($h, 9) | Out-Null
    # kept above the other windows, so that the point clicked is sure to be this window's
    [Win]::SetWindowPos($h, [IntPtr](-1), 0, 0, 0, 0, 0x0043) | Out-Null
    Start-Sleep -Milliseconds 150
    $spot = New-Object Win+POINT
    $spot.X = $r.L + 520; $spot.Y = $r.T + 640
    $under = [Win]::GetAncestor([Win]::WindowFromPoint($spot), 2)
    if ($under -eq $h) {
      [Win]::SetCursorPos($spot.X, $spot.Y) | Out-Null
      [Win]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [Win]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
      Start-Sleep -Milliseconds 250
    }
    if ([Win]::GetForegroundWindow() -eq $h) {
      [System.Windows.Forms.SendKeys]::SendWait("2")
      Start-Sleep -Milliseconds 150
      [System.Windows.Forms.SendKeys]::SendWait("{BACKSPACE}")
      $sent += 1
    }
  }
  if ($t -ge $next) {
    Start-Sleep -Milliseconds 300
    Save-Shot (Join-Path $Out ("t{0:d3}.png" -f $t))
    $next += $Every
  }
  foreach ($w in [Tops]::All()) {
    if ($windowsBefore -notcontains $w) {
      $parts = $w.Split("|", 3)
      $name = (Get-Process -Id ([int]$parts[0]) -ErrorAction SilentlyContinue).ProcessName
      [void]$windowsSeen.Add("$name | " + $parts[1] + " | " + $parts[2].Substring(0, [Math]::Min(60, $parts[2].Length)))
    }
  }
  Start-Sleep -Seconds 3
}
"windows that appeared: " + (($windowsSeen | Sort-Object) -join "  ;  ")
Save-Shot (Join-Path $Out "end.png")
"shots: $((Get-ChildItem $Out -Filter *.png).Count), key sent $sent times"
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
