# arch-expo

TUI: export an Arch binary repo from locally installed packages and config diffs.

**中文:** [README.md](README.md) · default UI is Chinese; English UI: `arch-expo --english`

## Docs

| Page | What it covers |
| --- | --- |
| [Intro](documents/en/intro.md) | What it does, export layout, two config trees |
| [Install](documents/en/install.md) | Source run, PKGBUILD / AUR, deps and env vars |
| [Runtime](documents/en/runtime.md) | Seven wizard steps, check rules, scan and publish |
| [Config](documents/en/config.md) | `default` vs `~/.config/arch-expo/`, dotted-path split files |
| [Author](documents/en/author.md) | Maintainer, license, contributing |

Split-file details: [`assets/README.md`](assets/README.md). Chinese index: [README.md](README.md).

## Quick start

```bash
cd arch-expo
cargo run --release -- --english
```

After install:

```bash
arch-expo --english
```

Do not start the whole program with sudo. Shortcuts are on the bottom status bar. Full flow: [Runtime](documents/en/runtime.md). Packaging: [Install](documents/en/install.md).

## License

Copyright 2026 huzzleonliu

This project is licensed under the [Apache License 2.0](LICENSE).
