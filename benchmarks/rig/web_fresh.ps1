# cause check after test W1: does the page reader hand back an old copy, and does asking for a fresh one help.
# a page that gives a new random number on every load shows a kept copy at once.
param([string]$Label = "run", [string]$Model = "claude-haiku-5-5")
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Set-Location C:\Users\USER\dev\ibexx
$b = cargo build -j 6 --example web_probe 2>&1 | Out-String
if ($b -cnotmatch "Finished") { "build failed"; ($b -split "`n" | Select-Object -Last 14); exit 1 }
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$exe = ".\target\debug\examples\web_probe.exe"
$random = "https://httpbin.org/uuid"
foreach ($n in 1..3) {
  "$Label random $n | " + ((& $exe $Model $random "Give the uuid on the page, nothing else." 2>&1 | ForEach-Object { "$_" }) -join " ")
}
$out = ((& $exe $Model "https://raw.githubusercontent.com/BurntSushi/ripgrep/master/Cargo.toml" "What is the version in the [package] section?" 2>&1 | ForEach-Object { "$_" }) -join " ")
"$Label ripgrep | " + $out.Substring(0, [Math]::Min(200, $out.Length))
