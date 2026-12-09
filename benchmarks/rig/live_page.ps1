# live check while building the page reader that fetches from this machine. none of these pages
# is one of the next test's.
param([string]$Model = "claude-haiku-5-5")
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
Set-Location C:\Users\USER\dev\ibexx
$b = cargo build -j 6 2>&1 | Out-String
if ($b -cnotmatch "Finished") { "build failed"; ($b -split "`n" | Select-Object -Last 12); exit 1 }
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$exe = ".\target\debug\ibexx.exe"
$asks = @(
  @("python", "https://www.python.org/downloads/", "What is the release date of the newest Python 3 release listed?"),
  @("cargo", "https://raw.githubusercontent.com/BurntSushi/ripgrep/master/Cargo.toml", "What is the version in the [package] section?"),
  @("example", "https://example.com", "What does the page say it is for?"),
  @("uuid", "https://httpbin.org/uuid", "What is the uuid on the page?"),
  @("pdf", "https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf", "What does the document say?"),
  @("bat1", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?"),
  @("bat2", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?"),
  @("bat3", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?"),
  @("bat4", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?"),
  @("bat5", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?"),
  @("bat6", "https://github.com/sharkdp/bat/releases/latest", "What is the version of this release?")
)
foreach ($ask in $asks) {
  $w = "$S\shots\page-try\" + $ask[0]
  Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $w | Out-Null
  & $exe --workspace $w run ("Use web_fetch once on " + $ask[1] + " and answer: " + $ask[2] + " Do not search.") --provider anthropic --model $Model --allow read,network 2>&1 | Out-Null
  $lines = & $exe --workspace $w log 2>&1 | Select-String -Pattern "tool      web_fetch|spent" | ForEach-Object { ("$_" -replace "\s+", " ").Trim() }
  $ask[0] + " | " + (($lines -join " || ").Substring(0, [Math]::Min(330, ($lines -join " || ").Length)))
}
