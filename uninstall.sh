#!/usr/bin/env bash
# Removes Monitor Panel: the program, its settings and its "Start with Windows" entry.
# Run it in Git Bash:   bash uninstall.sh
# If you installed to another folder, give the same INSTALL_DIR as then.
set -euo pipefail

stop() { printf '\n%s\n' "$*" >&2; exit 1; }
[ -t 0 ] && trap 'read -r -p "Press Enter to close. " _ || true' EXIT

case "$(uname -s)" in
  MINGW*|MSYS*) ;;
  *) stop "Run this in Git Bash on Windows, not in WSL, Linux or macOS." ;;
esac

dir="${INSTALL_DIR:-$(cygpath -u "$USERPROFILE")/Apps/Monitor Panel}"
[ ! -e "$dir/Cargo.toml" ] || stop "That folder holds the source code, not an installed Monitor Panel. Nothing was removed."
[ -f "$dir/monitor-panel.exe" ] || stop "Monitor Panel was not found in: $dir
If you installed it somewhere else, run:  INSTALL_DIR=\"/c/that/folder\" bash uninstall.sh"

export MP_EXE="$(cygpath -w "$dir/monitor-panel.exe")"
running() {
  powershell.exe -NoProfile -Command \
    'if (Get-Process monitor-panel -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $env:MP_EXE }) { "yes" } else { "no" }' </dev/null | tr -d '\r'
}
if [ "$(running)" = yes ]; then
  echo "Closing Monitor Panel..."
  "$dir/monitor-panel.exe" --exit
  for _ in 1 2 3 4 5 6 7 8 9 10; do [ "$(running)" = yes ] || break; sleep 1; done
  [ "$(running)" = no ] || stop "Monitor Panel is still running. Close it from its menu and try again. Nothing was removed."
fi

# The SAS reader, when a SAS drive was given permission. Windows asks, because it is in Program Files.
reader="$(cygpath -u "$(powershell.exe -NoProfile -Command '[Environment]::GetFolderPath("ProgramFiles")' </dev/null | tr -d '\r')")/Monitor Panel SAS Reader"
if [ -d "$reader" ]; then
  helper="$dir/sas-reader (part of Monitor Panel, no need to open).exe"
  [ -f "$helper" ] || helper="$dir/sas-reader.exe"
  [ -f "$helper" ] || stop "sas-reader.exe is missing from $dir, and it is needed to take back the SAS permission. Install again first. Nothing was removed."
  echo "Taking back the SAS drive permission. Choose Yes when Windows asks..."
  SAS_EXE="$(cygpath -w "$helper")" powershell.exe -NoProfile -Command \
    'try { exit (Start-Process $env:SAS_EXE "remove-all" -Verb RunAs -Wait -PassThru -WindowStyle Hidden).ExitCode } catch { exit 2 }' </dev/null ||
    stop "The SAS permission was not taken back, so Monitor Panel was not removed. Run this again and choose Yes."
fi

# Only the start-up entry that points to this copy.
powershell.exe -NoProfile -Command '
  $run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
  $entry = (Get-ItemProperty $run -ErrorAction SilentlyContinue)."Monitor Panel"
  if ($entry -and $entry.Trim([char]34) -eq $env:MP_EXE) {
    Remove-ItemProperty $run "Monitor Panel"
    Remove-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "Monitor Panel" -ErrorAction SilentlyContinue
  }
  exit 0' </dev/null

# Only Monitor Panel's own files; anything else in the folder stays.
for name in monitor-panel.exe sas-reader.exe "sas-reader (part of Monitor Panel, no need to open).exe" monitor-panel.settings monitor-panel.health monitor-panel.log \
            taskbar-layout.txt readings.txt "READ ME.txt" "LICENSE.txt" "OTHER LICENSES.txt"; do
  rm -f "$dir/$name"
done
if rmdir "$dir" 2>/dev/null; then
  echo "Monitor Panel is removed."
else
  echo "Monitor Panel is removed. The folder was kept because it holds other files: $(cygpath -w "$dir")"
fi
