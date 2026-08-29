# Config

[Back to README](../../README.en.md) · [中文](../config.md) · [Intro](intro.md) · [Install](install.md) · [Runtime](runtime.md) · [Author](author.md)

Finer split-file rules: [`assets/README.md`](../../assets/README.md).

## Locations

| Tree | In this repo | After install / at runtime |
| --- | --- | --- |
| Scan rules `default` | `assets/default.toml` + `assets/default/` | `/usr/share/arch-expo/` (also embedded in the binary) |
| User config `config` | `assets/config/` | `~/.config/arch-expo/` |

The program **does not** write `default/` into the user directory. To override scan rules, optionally place `~/.config/arch-expo/default.toml` yourself.

## User config tree `[config]`

`config.toml` **is the body of `[config]`**. Write `[package]` and `[programs.zsh]` in that file. Do not wrap them in `[config]` / `[config.xxx]`, or they become `[config.config.xxx]`.

Disk vs logical tables:

```text
~/.config/arch-expo/config.toml              → body of [config]
config/package.toml                          → [config.package]
config/programs/<program>.toml               → [config.programs.<program>]
config/meta/init.toml                        → [config.meta]
config/sync/init.toml                        → [config.sync]
config/sync/pacman.toml                      → [config.sync.pacman]
```

Path components starting with `_` are templates and are not loaded. `init.toml` is the table for that directory itself. More specific files override coarser ones; arrays merge with dedup; later scalars win.

If `config.toml` is missing on start, an example is copied, and `config/{programs,meta,sync}/_example.toml` is written.

### `[config.package]`

`blacklist`: packages left unchecked for config export and not backed up. Wins over `export = true`.

`install_blacklist`: packages left unchecked on the new-machine install page. Wins over `install = true` and export-list locks.

### `[config.programs.<pkg>]`

- `export = true`: force-check config export (can override the default package blacklist; cannot override user `[package.blacklist]`)
- `export = false`: leave config export unchecked; written only when unchecking a package already in the list
- no `export`: follow the package blacklist, else traces or the last export
- `install = true`: check the package on the new-machine install page (cannot override `[package.install_blacklist]`)
- `install = false`: do not install on a new machine
- no `install`: unlocked packages stay unchecked for install
- `whitelist` / `blacklist`: full paths; `~`, `$HOME`, `$XDG_*`, and `*` `?` `**` work. Whitelist always includes; blacklist always drops; whitelist wins if both match

The program only edits `export` / `install` in the main `config.toml`. It does not rewrite split `config/programs/*.toml` files.

### `[config.meta]`

Written to `config/meta/init.toml` after the first screen: repo name, maintainer, URL, prefix, `pkgver`, output directory, description. Each launch prefills `pkgver` with today's date (editable in the wizard); it is not the arch-expo tool version. The config file format is still renaming keys, so there is no `schema` field yet.

### `[config.sync]`

Written after a successful publish. `init.toml` is rsync user / host / remote directory; `pacman.toml` is the repo scheme, host, and path prefix.

## Scan rule tree `[global]` / `[programs]`

Do not put these under `[config]`. Next to `default.toml`, `default/programs/<program>.toml` is that program’s root table.

To add community rules for a package: copy `default/programs/_example.toml` to `default/programs/<program>.toml`, set `packages[0]` to the overlay owner, run `cargo test` locally, then open a PR.
