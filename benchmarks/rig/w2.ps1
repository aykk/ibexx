# test W2 (see PREREG.md): W1's ten web lookups and ten new ones, one `ibexx run` each, in an empty folder.
# usage: w2.ps1 -Pass A -Model claude-haiku-5-5 [-WebModel claude-haiku-5-5]
param([Parameter(Mandatory)][string]$Pass, [Parameter(Mandatory)][string]$Model, [string]$WebModel = "")
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$out = "$S\shots\w2\$Pass"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $out | Out-Null
$asks = @(
  "Search the web: what is the latest stable version of Rust, and on what date was it released?",
  "Search the web: what is the latest release of ripgrep on GitHub?",
  "Search the web: what is the current LTS version of Node.js?",
  "Search the web: what is the latest stable version of Go?",
  "Search the web: who won the 2026 Nobel Prize in Physics?",
  "Search the web: what is the latest stable version of the Linux kernel?",
  "Read https://www.iana.org/help/example-domains and tell me which RFC numbers it names.",
  "Read https://raw.githubusercontent.com/BurntSushi/ripgrep/master/Cargo.toml and tell me the package version and the rust-version.",
  "Read https://go.dev/doc/devel/release and tell me the date go1.24.0 was released.",
  "Read https://www.rfc-editor.org/rfc/rfc2606.txt and tell me the top-level domain names it reserves.",
  "Search the web: what is the latest release of fd (sharkdp/fd) on GitHub?",
  "Search the web: what is the latest stable version of PostgreSQL?",
  "Search the web: what is the latest version of the typescript package on npm?",
  "Search the web: who won the 2026 Nobel Prize in Chemistry?",
  "Search the web: what is the latest stable version of Git?",
  "Read https://raw.githubusercontent.com/sharkdp/fd/master/Cargo.toml and tell me the package version and the rust-version.",
  "Read https://github.com/sharkdp/bat/releases/latest and tell me the version of that release.",
  "Read https://nodejs.org/dist/latest/SHASUMS256.txt and tell me the Node.js version in the file names.",
  "Read https://www.rfc-editor.org/rfc/rfc8259.txt and tell me which RFC it obsoletes.",
  "Read https://www.kernel.org/finger_banner and tell me the latest mainline version."
)
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$line = "pass $Pass | model $Model | web model " + $(if ($WebModel) { $WebModel } else { "(the same)" }) + " | binary " + (Get-FileHash $exe -Algorithm SHA256).Hash.Substring(0, 16) + " | started " + (Get-Date -Format o)
$line | Set-Content -Path "$out\pass.txt" -Encoding utf8
$line
$n = 0
foreach ($ask in $asks) {
  $n += 1
  $w = "$out\q$n"
  New-Item -ItemType Directory -Force $w | Out-Null
  $more = @()
  if ($WebModel) { $more = @("--web-model", $WebModel) }
  $started = Get-Date
  $reply = & $exe --workspace $w run $ask --provider anthropic --model $Model --allow read,network @more 2>&1 | ForEach-Object { "$_" }
  $code = $LASTEXITCODE
  $reply | Set-Content -Path "$w\reply.txt" -Encoding utf8
  "q$n exit $code in " + [int]((Get-Date) - $started).TotalSeconds + " s"
}
$bash = "C:\Program Files\Git\bin\bash.exe"
$rig = "/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/bench-rig"
$truth = @(& $bash "$rig/web_truth.sh" 2>&1) + @(& $bash "$rig/web_truth2.sh" 2>&1)
$truth | ForEach-Object { "$_" } | Set-Content -Path "$out\truth.txt" -Encoding utf8
"pass $Pass ended " + (Get-Date -Format o)
