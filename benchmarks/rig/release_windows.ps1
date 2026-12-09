# does the release build of the app, which has no console of its own, open a console window when it
# starts a helper program? lists the windows that appear on screen while it runs a task.
param([string]$Task = "Say hello in one word.", [string]$Browser = "1", [int]$Wait = 25)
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
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\app\src-tauri\target\release\ibexx-app.exe"
$d = "$S\shots\release-try"
Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $d | Out-Null
$env:IBEXX_APP_FOLDER = $d; $env:IBEXX_APP_TASK = $Task; $env:IBEXX_APP_MODEL = "claude-haiku-5-5"; $env:IBEXX_APP_BROWSER = $Browser
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$before = [Tops]::All()
$p = Start-Process -FilePath $exe -PassThru
$seen = New-Object System.Collections.Generic.HashSet[string]
$until = (Get-Date).AddSeconds($Wait)
while ((Get-Date) -lt $until) {
  foreach ($w in [Tops]::All()) {
    if ($before -notcontains $w) {
      $parts = $w.Split("|", 3)
      $name = (Get-Process -Id ([int]$parts[0]) -ErrorAction SilentlyContinue).ProcessName
      [void]$seen.Add("$name | " + $parts[1] + " | " + $parts[2].Substring(0, [Math]::Min(70, $parts[2].Length)))
    }
  }
  Start-Sleep -Milliseconds 200
}
"windows that appeared while the release app ran (process | class | title):"
$seen | Sort-Object | ForEach-Object { "  " + $_ }
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
