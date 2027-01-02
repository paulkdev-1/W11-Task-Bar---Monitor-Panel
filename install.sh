#!/usr/bin/env bash
# Installs Monitor Panel for the current user. No administrator rights needed.
# Run it in Git Bash:   bash install.sh
# Another folder:       INSTALL_DIR="/d/Tools/Monitor Panel" bash install.sh
set -euo pipefail

stop() { printf '\n%s\n' "$*" >&2; exit 1; }
# Opened by double-click, the window would close before the message can be read.
[ -t 0 ] && trap 'read -r -p "Press Enter to close. " _ || true' EXIT

case "$(uname -s)" in
  MINGW*|MSYS*) ;;
  *) stop "Monitor Panel is for Windows 11. Run this in Git Bash (https://git-scm.com/download/win), not in WSL, Linux or macOS." ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dir="${INSTALL_DIR:-$(cygpath -u "$USERPROFILE")/Apps/Monitor Panel}"
if [ -e "$dir/Cargo.toml" ] || [ "$dir" -ef "$here" ]; then
  stop "Choose an install folder other than the one you downloaded."
fi

# The release zip holds the finished program; the source code has to be built first.
if [ -f "$here/monitor-panel.exe" ]; then
  exe="$here/monitor-panel.exe"
else
  [ -f "$here/Cargo.toml" ] || stop "monitor-panel.exe is not beside this script. Extract the whole zip first."
  export PATH="$PATH:$(cygpath -u "$USERPROFILE")/.cargo/bin"
  have_rust() { command -v cargo >/dev/null && cargo --version >/dev/null 2>&1; }
  have_cpp() {
    local finder="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
    [ -f "$finder" ] && [ -n "$("$finder" -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)" ]
  }
  ask_yes() {
    local answer
    while true; do
      read -r -p "Type yes when it is installed, or no to stop: " answer || stop "Stopped. Nothing was installed."
      case "${answer,,}" in
        y|yes) return ;;
        n|no) stop "Stopped. Nothing was installed." ;;
      esac
    done
  }

  echo "This is the source code. To build it you need:
  1. Rust                       https://rustup.rs
  2. Microsoft C++ build tools  https://visualstudio.microsoft.com/visual-cpp-build-tools/
     (choose \"Desktop development with C++\")
To skip both, download the finished program from the Releases page instead.
"
  until have_rust; do
    echo "Rust: NOT FOUND. Go to https://rustup.rs, download and run rustup-init.exe, then come back here."
    ask_yes
  done
  echo "Rust: found ($(cargo --version))"
  if ! have_cpp; then
    echo "Microsoft C++ build tools: NOT FOUND. Get them from the second address above, then come back here."
    ask_yes
  fi
  if have_cpp; then
    echo "Microsoft C++ build tools: found"
  else
    echo "Microsoft C++ build tools: still not found. Trying the build anyway."
  fi

  echo "Building Monitor Panel. The first time takes a few minutes..."
  (cd "$here" && cargo build --release --locked --target-dir target) ||
    stop "The build failed; see the messages above. If they mention link.exe, the Microsoft C++ build tools are missing: https://visualstudio.microsoft.com/visual-cpp-build-tools/"
  exe="$here/target/release/monitor-panel.exe"
fi

running() {
  MP_EXE="$(cygpath -w "$dir/monitor-panel.exe")" powershell.exe -NoProfile -Command \
    '$p = @(Get-Process monitor-panel -ErrorAction SilentlyContinue)
     if ($p | Where-Object { $_.Path -eq $env:MP_EXE }) { "here" } elseif ($p) { "elsewhere" } else { "no" }' </dev/null | tr -d '\r'
}

mkdir -p "$dir"
if [ "$(running)" = here ]; then
  echo "Closing the running Monitor Panel..."
  "$dir/monitor-panel.exe" --exit
  for _ in 1 2 3 4 5 6 7 8 9 10; do [ "$(running)" = here ] || break; sleep 1; done
  [ "$(running)" != here ] || stop "Monitor Panel is still running. Close it from its menu and try again."
fi

cp -f "$exe" "$dir/monitor-panel.exe"
# Only used when a SAS drive is given permission in the Disks panel.
reader="sas-reader (part of Monitor Panel, no need to open).exe"
for name in "$reader" sas-reader.exe; do
  if [ -f "$(dirname "$exe")/$name" ]; then
    cp -f "$(dirname "$exe")/$name" "$dir/$reader"
    rm -f "$dir/sas-reader.exe" # its name before, in the first 0.4 versions
    break
  fi
done
for name in "READ ME.txt" "LICENSE.txt" "OTHER LICENSES.txt"; do
  [ ! -f "$here/$name" ] || cp -f "$here/$name" "$dir/"
done
echo "Installed in: $(cygpath -w "$dir")"

if [ "$(running)" = elsewhere ]; then
  echo "Another copy of Monitor Panel is running. Close it, then open monitor-panel.exe in that folder."
else
  (cd "$dir" && ./monitor-panel.exe >/dev/null 2>&1 </dev/null &)
  echo "Monitor Panel is starting. Right-click the bar for the settings and \"Start with Windows\"."
fi
