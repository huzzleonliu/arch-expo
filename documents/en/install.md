# Install

[Back to README](../../README.en.md) · [中文](../install.md) · [Intro](intro.md) · [Runtime](runtime.md) · [Config](config.md) · [Author](author.md)

## Runtime dependencies

- Arch Linux (or a compatible pacman environment)
- `pacman` (installed packages and mtree)
- Optional: `paru` or `yay` (AUR deps and building `{repo}-aur`)
- `ssh` and `rsync` on this machine when publishing a remote repo

Do not start the whole program with `sudo cargo run` or `sudo arch-expo`: `makepkg` forbids root. When scanning root-only files under `/etc`, the UI leaves fullscreen and runs `sudo -v`. The password is only used to read or copy those files.

## English UI

```bash
arch-expo --english
# from source:
cargo run --release -- --english
```

`--help` can be combined with `--english` (`arch-expo --english --help`). `-e` is the same as `--english`.

## Run from source (development)

Needs `rust` / `cargo` (`edition = 2021`).

```bash
cd arch-expo
cargo run --release
```

`cargo test` runs the built-in tests. Scan rules and user-config templates live in `assets/` and are embedded even without installing.

## Package with PKGBUILD

Packaging files are in `arch-package/`: `PKGBUILD` and `arch-expo.install`.

The PKGBUILD `source` currently points at the GitHub arch-expo repo. For a local install, point `source` at this directory or your own git URL, then:

```bash
cd arch-package
makepkg -si
```

After install:

| Path | Contents |
| --- | --- |
| `/usr/bin/arch-expo` | Binary |
| `/usr/share/arch-expo/` | Scan rules `default.toml` + `default/`, plus user-config templates |
| `/usr/share/licenses/arch-expo/LICENSE` | Apache-2.0 full text |
| `~/.config/arch-expo/` | User config (templates on first run or install hook; existing `config.toml` is not overwritten) |

`post_install` may insert a commented local-repo snippet at the top of `/etc/pacman.conf`. Uncomment it after you export.

## Install from AUR

Once the package is on the AUR:

```bash
paru -S arch-expo
# or
yay -S arch-expo
```

A rolling package may be named `arch-expo-git`; use whatever was actually uploaded.

## Environment variables (optional)

| Variable | Effect |
| --- | --- |
| `ARCH_EXPO_CONFIG` | User config dir, default `~/.config/arch-expo` |
| `ARCH_EXPO_LIST` | User list file, default `config.toml` in that dir |
| `ARCH_EXPO_RULES` | Extra scan-rule root, stacked on the built-in rules |

## Using the exported repo on a new machine

1. Add the `[repo]` snippet from the export to `pacman.conf` (or a `file://` local path).
2. `pacman -Sy`, then install the meta package.
3. For AUR deps, use `{repo}-aur` or `scripts/install-aur.sh`.
4. Run `*-apply` for each overlay (files under `$HOME`); then `sudo *-apply --system` for paths outside home (or once: `sudo meta-apply --system`). Install hooks **do not** apply automatically. Per-file failures are skipped. If anything failed, `apply-error/` on the login user’s desktop gets a `.log` and a `-retry.sh` (`--system` uses the same folder, with `system` in the filename).
