# check B1, part 4: a conversation that began without the browser goes on with it, and one that
# had the browser goes on without it. on the command line, with the same helper the app starts.
param([string]$Model = "claude-haiku-5-5")
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$helper = "browser=npx -y @playwright/mcp@0.0.86 --isolated --headless"
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
function Say($w, $text, [string[]]$more) {
  & $exe --workspace $w run @more $text --provider anthropic --model $Model --allow read,network 2>&1 | ForEach-Object { "$_".Substring(0, [Math]::Min(260, "$_".Length)) } | Select-Object -First 4
  "exit code: $LASTEXITCODE"
}
$w = "$S\shots\midway-on"
Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $w | Out-Null
"== began without the browser"
Say $w "Say hello in one word." @()
"== goes on with it"
Say $w "Now use the browser: open https://example.com and tell me the title of the page." @("--continue", "--mcp", $helper)
"== and goes on without it again"
Say $w "In one line: what was the title of the page you opened?" @("--continue")
& $exe --workspace $w log 2>&1 | ForEach-Object { "$_" } | Where-Object { $_ -match "tool " } | ForEach-Object { $_.Substring(0, [Math]::Min(130, $_.Length)) } | Select-Object -First 6
