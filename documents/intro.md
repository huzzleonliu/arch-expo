# 简介

[返回 README](../README.md) · [English](en/intro.md) · [安装](install.md) · [运行逻辑](runtime.md) · [配置](config.md) · [作者](author.md)

## 这是什么

**arch-expo** 是给 Arch Linux 用的终端界面（TUI）：对比本机文件和 pacman 本地数据库里的 mtree，按应用把「改过的配置」打成 overlay 包，再组成一个可 `repo-add` 的二进制仓库。

装到新机器上时，先装元包拉齐软件列表，再跑各配置包的 `*-apply`，把模板写进家目录或 `/etc`。`pacman -S` **不会**自动覆盖 `~/.config`。

## 解决什么问题

换机、重装或同步多台 Arch 时，官方仓库只有软件本身，没有你的点文件和 `/etc` 改动。手工拷 `~/.config` 容易带上缓存、密钥和机器相关文件。arch-expo 按包归属扫描、过滤噪音，导出的是可维护的 PKGBUILD，而不是一整份家目录 tar。

## 导出长什么样

| 产物 | 作用 |
| --- | --- |
| `{仓库名}` 元包 | 转移配置且能在同步库解析的软件 + overlay 写入 `depends`（装不上则整次失败）；其余新机安装由 `*-apply` 逐个装（失败跳过）；AUR 转移配置与未勾选但扫到配置的依赖写入 `optdepends` |
| `{仓库名}-aur` | 仅 AUR 依赖的伴侣 PKGBUILD，给 `paru -Bi` 用，不进 `repo-add` |
| `{前缀}-<程序>` overlay | 该程序改动过的配置；与元包共用 `pkgver`；`*-apply` 写入 `$HOME`，`sudo *-apply --system` 写入家目录以外 |
| `common/apply-lib.sh` | 备份、合并目录、按清单安装等公共函数 |

系统文件不打进官方包已占用的路径（避免 pacman 冲突），只放在 `/usr/share/<配置包>/`，安装后再 apply。密钥、`machine-id`、`ssh_host_*` 等默认不会导出。

## 两棵配置树

- **扫描规则**（`default`）：哪些路径算配置、什么是噪音。内置在程序里，安装后在 `/usr/share/arch-expo/`。
- **用户配置**（`config`）：勾选、仓库名、rsync。在 `~/.config/arch-expo/`。

两者不要混放。细节见 [配置](config.md)。

## 许可

Apache License 2.0，全文见仓库根目录 [LICENSE](../LICENSE)。
