# ramchk

A friendlier `htop` for one question: **what is eating my RAM, and what can I quit to get it back?**

![ramchk's interactive view, shown with sample data](docs/screenshot.png)

- **Groups processes by app.** 40 "Google Chrome Helper (Renderer)" processes become one "Google Chrome" row. macOS helpers (VMs, WebKit, XPC services) are charged to the app that started them, the way Activity Monitor does it.
- **Shows real memory.** On macOS it reads each process's *physical footprint* (the number Activity Monitor shows) instead of RSS, which counts shared pages more than once.
- **Says what's safe to kill:** `safe` (regular apps), `caution` (CLI tools, dev servers, VMs), `this term` (the session you're in), `system` (the OS).
- **Suggests what to quit.** The "Free up RAM" panel lists the biggest safe wins, with how much RAM you'd have available after each one.
- **Kills from the UI:** a whole app or a single process, graceful (SIGTERM) or forced (SIGKILL).

## Install

With [Homebrew](https://brew.sh), on macOS or Linux:

```sh
brew install coderhs/tap/ramchk
```

`brew upgrade ramchk` updates it.

Or build it from source, which needs [Rust](https://rustup.rs):

```sh
curl -fsSL https://raw.githubusercontent.com/coderhs/ramchk/main/install.sh | sh
```

Or from a clone:

```sh
git clone https://github.com/coderhs/ramchk.git && cd ramchk
./install.sh                    # installs to ~/.local/bin
PREFIX=/usr/local ./install.sh  # or somewhere else
```

### Building

| Command | Output |
| --- | --- |
| `make release` | `dist/ramchk` for this machine |
| `make universal` | `dist/ramchk-macos-universal` (Apple Silicon + Intel) |
| `make linux` | `dist/ramchk-linux-{amd64,arm64}`, static, built in Docker |

## Use

```sh
ramchk            # interactive view
ramchk top -n 20  # print the biggest apps and exit
ramchk free 4G    # fewest apps to quit to free 4 GB
ramchk --flat     # one row per process instead of per app
```

| Key | Action |
| --- | --- |
| `↑↓` / `j`, PgUp/PgDn, Home/End | move |
| `enter` / `space`, `→` `←` | expand / collapse an app's processes |
| `x` / `k` / `d` / Del | kill the selected app or process (asks first: `y` graceful, `F` force) |
| `s` | sort by memory / cpu / name |
| `g` | toggle grouping by app |
| `/` | filter |
| `r` | refresh now (auto every 2s) |
| `q` / Esc | quit |

Works on macOS and Linux. On Linux, memory is RSS and processes are grouped by name.
