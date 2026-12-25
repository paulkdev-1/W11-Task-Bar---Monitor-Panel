# Monitor Panel

A small bar on the empty part of the Windows 11 taskbar, before the Start button. It shows your network, processor, graphics card, memory, disks and protection at a glance. Click a tile for details.

![The bar](pictures/bar.png)

![The protection panel](pictures/protection.png) ![The settings](pictures/settings.png)

## What it shows

- **Network, CPU, GPU, memory**: the number now, whether it is rising or falling, and a graph of the last minute in the panel
- **Disks**: how busy and how full they are, bad sectors, wear, temperature and hours of use, where the disk reports them
- **Protection**: firewall, antivirus, VPN and a waiting restart, as one green, amber or red shield

## Install

It installs for you only and needs no administrator rights. There are two ways.

### The finished program (no Rust needed)

1. Download the `Monitor Panel` zip from **Releases** and extract it to a folder you will keep.
2. Open `monitor-panel.exe`. That is all: it runs from that folder.

Or, if you have [Git for Windows](https://git-scm.com/download/win), right-click in the extracted folder, choose **Open Git Bash here** and run `bash install.sh`. It copies the program to `Apps\Monitor Panel` in your user folder and starts it.

### From the source code (needs Rust)

Use this if you clicked **Code > Download ZIP** or cloned the repository. **Install these three first:**

1. [Git for Windows](https://git-scm.com/download/win), for Git Bash, which runs the `.sh` scripts
2. [Rust](https://rustup.rs)
3. [Microsoft C++ build tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/): choose "Desktop development with C++"

Then open Git Bash in the folder and run:

```
bash install.sh
```

It checks for Rust and the C++ build tools first. If one is missing, it shows where to get it and waits for you to type `yes` once it is installed. Then it builds the program, copies it to `Apps\Monitor Panel` in your user folder and starts it. To update later, download the new version and run it again; your settings are kept.

To use another folder: `INSTALL_DIR="/d/Tools/Monitor Panel" bash install.sh`

### After installing

Right-click the bar, or click the shield icon near the clock, for the settings, "Start with Windows" and the rest.

It needs 64-bit Windows 11 with centred taskbar icons. The taskbar can be at the bottom, top, left or right of the screen; at the left or right the tiles are stacked. With the icons aligned to the left (or to the top, on a side taskbar) there is no empty part, so the bar hides.

The program has no paid signature, so Windows may say "Windows protected your PC". If you trust this page, click **More info**, then **Run anyway**. PCs with Smart App Control turned on may block it completely.

## Uninstall

If you used `install.sh`, open Git Bash in the downloaded folder and run:

```
bash uninstall.sh
```

It closes the program and removes it, its settings and its "Start with Windows" entry. If you chose another folder with `INSTALL_DIR`, give the same one here.

If you only extracted the zip: untick "Start with Windows" in the menu, choose "Close Monitor Panel", then delete the folder.

## Light and private

- About 17 MB of memory and under 1% of one processor core at rest, measured on one PC
- Never asks for administrator rights
- Does not use the internet and sends nothing anywhere
- Does not change or patch Windows or the taskbar; it is a window that sits on top

## Known limits

- It has been tested on one PC so far. Display scaling other than 100%, an auto-hidden taskbar, RAID sets and SAS disks are built for but untested. A taskbar at the top, left or right was tested with a pretend taskbar only, not yet with the real one.
- It shows on the main screen's taskbar only.
- Power and fan percentage of the graphics card are shown for NVIDIA cards only.

## Build it yourself

With [Rust](https://rustup.rs) and the Microsoft C++ build tools installed:

```
cargo test
cargo build --release
```

The program is then `target\release\monitor-panel.exe`.

## License

[MIT](LICENSE.txt), copyright (c) 2026 M3tou. Free to use, change and share. It comes with no guarantee: you use it at your own risk, and the maker is not responsible for any damage or loss that comes from using it.
