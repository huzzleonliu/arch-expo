# Intro

[Back to README](../../README.en.md) · [中文](../intro.md) · [Install](install.md) · [Runtime](runtime.md) · [Config](config.md) · [Author](author.md)

## What this is

**arch-expo** is a TUI for Arch Linux. It compares local files with the mtree in pacman’s local database, packs changed configs per application into overlay packages, then builds a `repo-add` binary repository.

On a new machine, install the meta package to pull in the software list, then run each overlay’s `*-apply` to write templates into the home directory or `/etc`. `pacman -S` **does not** overwrite `~/.config` by itself.

## What problem it solves

When you reinstall or sync several Arch boxes, official repos ship the software, not your dotfiles or `/etc` edits. Copying `~/.config` wholesale often brings caches, secrets, and machine-specific files. arch-expo scans by package ownership, filters noise, and exports maintainable PKGBUILDs instead of a home-directory tarball.

## What the export looks like

| Output | Role |
| --- | --- |
| `{repo}` meta package | Packages selected for config export and resolvable in sync DBs plus overlays go in `depends` (the whole install aborts if they cannot be installed); extra new-machine installs are applied one-by-one by `*-apply` (failures skipped); export-list AUR and unchecked deps with scanned configs go in `optdepends` |
| `{repo}-aur` | AUR-only companion PKGBUILD for `paru -Bi`; not `repo-add`ed |
| `{prefix}-<program>` overlay | Changed configs for that program; shares `pkgver` with the meta package; `*-apply` writes `$HOME`, `sudo *-apply --system` writes everything else |
| `common/apply-lib.sh` | Shared helpers: backup, merge dirs, install from a manifest |

System files are not packed onto paths already owned by official packages (to avoid pacman conflicts). They live under `/usr/share/<overlay>/` and are applied after install. Secrets, `machine-id`, `ssh_host_*`, and similar paths are skipped by default.

## Two config trees

- **Scan rules** (`default`): which paths count as config and what is noise. Built into the binary; after install they live in `/usr/share/arch-expo/`.
- **User config** (`config`): check state, repo name, rsync. Lives in `~/.config/arch-expo/`.

Do not mix the two. Details: [Config](config.md).

## License

Apache License 2.0; full text is [LICENSE](../../LICENSE) at the repo root.
