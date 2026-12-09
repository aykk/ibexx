# cause check after test W2: how often does the page reader hand back an old release for one address.
# the same page read several times, and what the reader said each time.
param([int]$Times = 6, [string]$Model = "claude-haiku-5-5", [string]$Url = "https://github.com/sharkdp/bat/releases/latest")
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
"direct, by curl: " + ((curl.exe -s -L -o NUL -w "%{url_effective}" $Url))
foreach ($n in 1..$Times) {
  $w = "$S\shots\bat-latest\r$n"
  Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $w | Out-Null
  & $exe --workspace $w run "Use web_fetch once on $Url and tell me the version of that release. Do not search." --provider anthropic --model $Model --allow read,network 2>&1 | Out-Null
  $said = & $exe --workspace $w log 2>&1 | Select-String -Pattern "tool      web_fetch" | ForEach-Object { "$_".Substring(0, [Math]::Min(150, "$_".Length)) }
  "read $n at " + (Get-Date -Format "HH:mm:ss") + " | " + ($said -join " || ")
}
