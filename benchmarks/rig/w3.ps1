# test W3 (see PREREG.md): the twenty web lookups of W1 and W2 and ten new ones, one `ibexx run` each,
# in an empty folder. lookup 30 reads a page served on this machine for the length of the pass.
# usage: w3.ps1 -Pass A -Model claude-haiku-5-5
param([Parameter(Mandatory)][string]$Pass, [Parameter(Mandatory)][string]$Model)
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$out = "$S\shots\w3\$Pass"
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
  "Read https://www.kernel.org/finger_banner and tell me the latest mainline version.",
  "Search the web: what is the latest release of jq (jqlang/jq) on GitHub?",
  "Search the web: what is the latest stable version of Ruby?",
  "Search the web: what is the latest version of the requests package on PyPI?",
  "Search the web: who won the 2026 Nobel Prize in Literature?",
  "Search the web: what is the latest stable version of nginx?",
  "Read https://github.com/jqlang/jq/releases/latest and tell me the version of that release.",
  "Read https://github.com/junegunn/fzf/releases/latest and tell me the version of that release.",
  "Read https://raw.githubusercontent.com/junegunn/fzf/master/CHANGELOG.md and tell me the first version number in the file.",
  "Read https://www.postgresql.org/support/versioning/ and tell me the current minor version of PostgreSQL 17.",
  "Read http://127.0.0.1:8765/notes.html and tell me the code word on the page."
)
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }

# the page on this machine, with a code word made up for this pass
$site = "$out\site"
New-Item -ItemType Directory -Force $site | Out-Null
$word = (@("heron", "walnut", "copper", "lantern", "meadow", "pebble", "saffron", "thistle") | Get-Random) + "-" + (Get-Random -Minimum 1000 -Maximum 9999)
"<html><head><title>Notes</title></head><body><h1>Notes</h1><p>Kept for the team.</p><p>The code word is <b>$word</b>.</p></body></html>" | Set-Content -Path "$site\notes.html" -Encoding utf8
$word | Set-Content -Path "$out\codeword.txt" -Encoding utf8
$server = Start-Process -FilePath python -ArgumentList "-m", "http.server", "8765", "--bind", "127.0.0.1", "--directory", "`"$site`"" -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2

$line = "pass $Pass | model $Model | lookups on the default | binary " + (Get-FileHash $exe -Algorithm SHA256).Hash.Substring(0, 16) + " | started " + (Get-Date -Format o)
$line | Set-Content -Path "$out\pass.txt" -Encoding utf8
$line
$n = 0
foreach ($ask in $asks) {
  $n += 1
  $w = "$out\q$n"
  New-Item -ItemType Directory -Force $w | Out-Null
  $started = Get-Date
  $reply = & $exe --workspace $w run $ask --provider anthropic --model $Model --allow read,network 2>&1 | ForEach-Object { "$_" }
  $code = $LASTEXITCODE
  $reply | Set-Content -Path "$w\reply.txt" -Encoding utf8
  "q$n exit $code in " + [int]((Get-Date) - $started).TotalSeconds + " s"
}
Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
$bash = "C:\Program Files\Git\bin\bash.exe"
$rig = "/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/bench-rig"
$truth = @(& $bash "$rig/web_truth.sh" 2>&1) + @(& $bash "$rig/web_truth2.sh" 2>&1) + @(& $bash "$rig/web_truth3.sh" 2>&1) + @("30 code word: $word")
$truth | ForEach-Object { "$_" } | Set-Content -Path "$out\truth.txt" -Encoding utf8
"pass $Pass ended " + (Get-Date -Format o)
