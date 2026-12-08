#!/bin/sh
# Installs Ibexx's command line on macOS and Linux: the latest release, in
# ~/.local/bin. No root and no Rust needed.
#
#   curl -fsSL https://www.ibexx.dev/install.sh | sh
#
# Everything is in functions, called on the last line, so a download cut
# short runs nothing.
set -eu

repo=aykk/ibexx
cargo_line="cargo install --git https://github.com/$repo ibexx"

main() {
    case "$(uname -s)" in
    Darwin) build=macos ;;
    Linux)
        case "$(uname -m)" in
        x86_64 | amd64) build=linux-x64 ;;
        aarch64 | arm64) build=linux-arm64 ;;
        *) fail "there is no build of Ibexx for $(uname -m) yet. Build it from source: $cargo_line" ;;
        esac
        ;;
    *) fail "this is for macOS and Linux. On Windows, in PowerShell: irm https://www.ibexx.dev/install.ps1 | iex" ;;
    esac
    need curl
    tag=$(curl -fsL "https://api.github.com/repos/$repo/releases/latest" |
        sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
    [ -n "$tag" ] || fail "the latest release could not be found"
    version=${tag#v}
    name="ibexx-$version-$build"
    from="https://github.com/$repo/releases/download/$tag"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    echo "Downloading Ibexx $version..."
    curl -fsL "$from/$name" -o "$tmp/ibexx" ||
        fail "Ibexx $version has no build for $build. Build it from source: $cargo_line"
    # checked against the release's own list of checksums before anything is put in place
    curl -fsL "$from/SHA256SUMS.txt" -o "$tmp/sums"
    want=$(awk -v name="$name" '{ file = $2; sub(/^\*/, "", file); if (file == name) { print $1; exit } }' "$tmp/sums")
    got=$(sum_of "$tmp/ibexx")
    if [ -z "$want" ] || [ "$want" != "$got" ]; then
        fail "the download does not match the release's checksum. Nothing was installed."
    fi

    dir="$HOME/.local/bin"
    mkdir -p "$dir"
    chmod +x "$tmp/ibexx"
    mv -f "$tmp/ibexx" "$dir/ibexx"
    echo "Installed Ibexx $version in $dir/ibexx."
    case ":$PATH:" in
    *":$dir:"*) echo "Run: ibexx --help" ;;
    *) on_path "$dir" ;;
    esac
}

# Put `dir` on the PATH of the shell the person uses, for terminals opened from now on.
on_path() {
    shell=$(basename "${SHELL:-sh}")
    case "$shell" in
    fish)
        echo "Add it to your PATH with: fish_add_path $1"
        return
        ;;
    zsh) rc="$HOME/.zshrc" ;;
    bash)
        # a terminal on a Mac starts a login shell, which reads .bash_profile
        if [ "$(uname -s)" = Darwin ]; then rc="$HOME/.bash_profile"; else rc="$HOME/.bashrc"; fi
        ;;
    *) rc="$HOME/.profile" ;;
    esac
    line="export PATH=\"$1:\$PATH\""
    if ! grep -qsF "$line" "$rc"; then
        printf '\n# Ibexx\n%s\n' "$line" >>"$rc"
    fi
    echo "Added $1 to your PATH in $rc. Open a new terminal, then run: ibexx --help"
}

sum_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

need() {
    command -v "$1" >/dev/null 2>&1 || fail "this needs $1"
}

fail() {
    echo "ibexx install: $*" >&2
    exit 1
}

main "$@"
