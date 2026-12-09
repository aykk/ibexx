# choice 1 before test W1: basic against dynamic-filtering web tools, side request only, each twice.
param([string]$Model = "claude-haiku-5-5", [string[]]$Variants = @("basic", "dynamic"), [int]$Times = 2)
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Set-Location C:\Users\USER\dev\ibexx
$b = cargo build -j 6 --example web_probe 2>&1 | Out-String
if ($b -cnotmatch "Finished") { "build failed"; ($b -split "`n" | Select-Object -Last 14); exit 1 }
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$exe = ".\target\debug\examples\web_probe.exe"
$asks = @(
  @("search", "What is the latest stable version of Python 3?"),
  @("search", "What is the latest stable version of the Tauri framework?"),
  @("read", "https://www.python.org/downloads/", "What is the release date of the newest Python 3 release listed?"),
  @("read", "https://example.com", "What does the page say it is for?")
)
foreach ($variant in $Variants) {
  foreach ($n in 1..$Times) {
    $q = 0
    foreach ($ask in $asks) {
      $q += 1
      $out = if ($ask[0] -eq "search") { & $exe $Model $variant search $ask[1] 2>&1 } else { & $exe $Model $variant read $ask[1] $ask[2] 2>&1 }
      $lines = @($out | ForEach-Object { "$_" })
      "$variant run $n q$q | " + $lines[0]
      if ($lines.Count -gt 1) { "    " + $lines[1].Substring(0, [Math]::Min(330, $lines[1].Length)) }
    }
  }
}
