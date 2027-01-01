<p align="center"><img src="docs/images/icon.png" width="96" alt=""></p>

<h1 align="center">Bayan</h1>

<p align="center"><b>A fast terminal for Windows, written in Rust.</b><br>
Tabs, split panes, files and Git changes in one calm window.</p>

<p align="center">
<a href="https://github.com/jaqop/bayan/releases/latest/download/bayan-setup.exe"><b>Download for Windows</b></a>
· <a href="https://github.com/jaqop/bayan/releases">Releases</a>
· <a href="docs/GUIDE.md">Guide</a>
· <a href="docs/SETTINGS.md">Settings</a>
</p>

<p align="center">
<a href="https://github.com/jaqop/bayan/actions/workflows/ci.yml"><img src="https://github.com/jaqop/bayan/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
<a href="https://github.com/jaqop/bayan/releases/latest"><img src="https://img.shields.io/github/v/release/jaqop/bayan" alt="Latest release"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

![Bayan with three tabs, three panes and the files of a project at the side](docs/images/window.png)

<!-- Release 0.2.0: delete the next line once v0.2.0 is published. -->
> This page shows version 0.2.0, which is about to be released. Until then the download is 0.1.0, with the older look.

## Download

**[bayan-setup.exe](https://github.com/jaqop/bayan/releases/latest/download/bayan-setup.exe)**
installs Bayan for your account, without administrator rights. It needs 64-bit
Windows 10 (1809) or later. Bayan is not signed yet, so Windows may warn you:
choose **More info**, then **Run anyway**.

<!-- Release 0.2.0: the two portable downloads, with Git and without, go here
     in place of the next paragraph once their files are published. -->
To install nothing, take `bayan-*.zip` from
[the newest release](https://github.com/jaqop/bayan/releases/latest), unzip it
anywhere and run `bayan.exe`.

## What you get

### A window that stays out of the way

- **Tabs** with groups and colours. Reopen the one you closed, or drag a tab onto a pane to split it.
- **Split panes**, up to 16 in a tab, in any arrangement. Zoom one, or type in all of them at once.
- **A side panel** with your tabs, files and Git changes. It stays closed until you ask for it.
- **24 themes**, light and dark, and **17 fonts** with ligatures, icons and emoji.

| Light or dark | Every setting on a page |
|---|---|
| ![The same window in the light theme](docs/images/window-light.png) | ![The settings, open on Appearance](docs/images/settings-en.png) |

### Less typing

- **One search for everything**: commands, tabs, files, output and history, with Ctrl+Shift+P.
- **Suggestions while you type**, and Tab completion for git, cargo, npm, docker and more in cmd.
- **The Git branch** at cmd's prompt, and one list of aliases for cmd, PowerShell, bash and zsh.
- **The tasks of your project** and **the ports in use**, each in a list: run, open or stop one from there.
- **Links and file paths** open with Ctrl+click. `file:line` opens in your editor.

| Find any command | See what changed |
|---|---|
| ![The command palette](docs/images/palette.png) | ![The Git changes of a project in the side panel](docs/images/changes.png) |

### Work that keeps going

- **Close the window, keep the programs.** Open Bayan again and they are still running, until you sign out of Windows.
- **Coding agents** such as Claude Code: see at a glance which tab is working, waiting for you or done.
- **Tabs for your agent**: if you allow it, Claude Code opens [tabs of its own](docs/AGENTS.md) for servers and builds, and you watch it work.
- **SSH, SFTP and port forwards** built in, with an offer to reconnect when a connection drops.
- **Search, copy or save** the output of any pane, and jump from one command to the next.

### Fast and light

- Written in Rust. It starts without waiting for the graphics card, and turns to it when there is a lot to draw.
- A window with nothing new to show draws nothing.
- Long histories are packed: 100,000 lines of source code take about 18 MB.
- Speed and memory are measured on every change to the code.

### For everyone

- **99 interface languages.** Bayan starts in the language of your Windows.
- **Every script**: Chinese, Japanese, Korean, Cyrillic, Greek, Hindi, and right-to-left text in its proper order.
- **Accessibility**: high contrast, the Windows text size and screen readers.
- **No usage data** is collected.

| 简体中文 | Русский | 日本語 | العربية |
|---|---|---|---|
| ![Settings in Chinese](docs/images/settings-zh.png) | ![Settings in Russian](docs/images/settings-ru.png) | ![Settings in Japanese](docs/images/settings-ja.png) | ![Settings in Arabic](docs/images/settings-ar.png) |

## First steps

| To | Do |
|---|---|
| Find any command | **Ctrl+Shift+P** |
| Open a tab, or reopen a closed one | **Ctrl+T**, **Ctrl+Shift+T** |
| Split side by side, or below | **Ctrl+Shift+E**, **Ctrl+Shift+O** |
| Move between panes | **Alt+arrows** |
| Show tabs, files and Git changes | **Ctrl+F8**, or the first button of the bar |
| Paste, or open the menu | right-click once, or twice |
| Change the look | **…** in the bar, then Settings |

All shortcuts are in the [guide](docs/GUIDE.md#shortcuts), and you can change every one of those listed there.

## More

- [Guide](docs/GUIDE.md): shortcuts, search, and starting Bayan from a command line or Explorer
- [Settings](docs/SETTINGS.md): `config.json`, key by key
- [SSH](docs/SSH.md), [scripting in Lua](docs/SCRIPTING.md), [images in the terminal](docs/IMAGES.md), [text direction](docs/BIDI.md)
- [Building from source](docs/BUILD.md)
- [Project log](docs/HISTORY.md): what was built, and how it was tested

Bayan is updated often. Found a fault, or a wrong word in your language?
[Open an issue](https://github.com/jaqop/bayan/issues). The translations have
not been read by native speakers yet, and a correction is one line in
[`src/locales`](src/locales).

## License

[MIT](LICENSE). The fonts and other parts that come with Bayan keep their own
licences, listed in [NOTICE](NOTICE).
