# Installs Ibexx's command line on Windows: the latest release, in your own
# folder and on your PATH. No admin rights and no Rust needed.
#
#   irm https://www.ibexx.dev/install.ps1 | iex
#
# Run inside a block of its own, so nothing it sets stays in your session.
& {
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"
    # Windows PowerShell 5.1 does not ask for TLS 1.2 by itself
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $dir = Join-Path $env:LOCALAPPDATA "Programs\ibexx"
    $release = Invoke-RestMethod "https://api.github.com/repos/aykk/ibexx/releases/latest" -Headers @{ "User-Agent" = "ibexx-install" }
    $version = $release.tag_name.TrimStart("v")
    $assets = @{}
    foreach ($asset in $release.assets) { $assets[$asset.name] = $asset.browser_download_url }

    # Windows on Arm gets its own build when the release has one, and the x64 one otherwise,
    # which Windows runs in emulation
    $arch = try { [string][System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture } catch { $env:PROCESSOR_ARCHITECTURE }
    $arm = "ibexx-$version-windows-arm64.zip"
    # the program and its grammars, zipped; a release before 0.9.4 has the program alone
    $zip = "ibexx-$version-windows-x64.zip"
    $exe = "ibexx-$version-windows-x64.exe"
    if ($arch -match "arm64" -and $assets.ContainsKey($arm)) { $name = $arm; $zip = $arm }
    elseif ($assets.ContainsKey($zip)) { $name = $zip }
    elseif ($assets.ContainsKey($exe)) { $name = $exe }
    else { throw "Ibexx $version has no command line for Windows." }

    $temp = Join-Path ([IO.Path]::GetTempPath()) ("ibexx-" + [guid]::NewGuid())
    New-Item -ItemType Directory $temp | Out-Null
    try {
        Write-Host "Downloading Ibexx $version..."
        $file = Join-Path $temp $name
        Invoke-WebRequest $assets[$name] -OutFile $file -UseBasicParsing
        # checked against the release's own list of checksums before anything is put in place
        $sums = Join-Path $temp "SHA256SUMS.txt"
        Invoke-WebRequest $assets["SHA256SUMS.txt"] -OutFile $sums -UseBasicParsing
        $line = Get-Content $sums | Where-Object { ($_ -split "\s+")[-1].TrimStart("*") -eq $name } | Select-Object -First 1
        $want = if ($line) { ($line -split "\s+")[0] } else { "" }
        if (-not $want -or (Get-FileHash $file -Algorithm SHA256).Hash -ne $want.ToUpper()) {
            throw "The download does not match the release's checksum. Nothing was installed."
        }
        New-Item -ItemType Directory -Force $dir | Out-Null
        if ($name -eq $zip) {
            Expand-Archive $file -DestinationPath $temp -Force
            Copy-Item (Join-Path $temp "ibexx-$version\*") $dir -Force
        } else {
            Copy-Item $file (Join-Path $dir "ibexx.exe") -Force
            # this program keeps its grammars inside; a file left by another version is not its own
            Remove-Item (Join-Path $dir "ibexx_grammars.dll") -ErrorAction SilentlyContinue
        }
    } finally {
        Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
    }

    # on your PATH for terminals opened from now on, and in this one
    $path = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $path) { $path = "" }
    if (($path -split ";") -notcontains $dir) {
        [Environment]::SetEnvironmentVariable("Path", ((@($path.TrimEnd(";"), $dir) | Where-Object { $_ }) -join ";"), "User")
    }
    if (($env:Path -split ";") -notcontains $dir) { $env:Path = "$env:Path;$dir" }
    Write-Host "Installed Ibexx $version in $dir. Run: ibexx --help"
}
