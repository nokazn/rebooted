# rebooted

[![ci](https://github.com/nokazn/rebooted/actions/workflows/ci.yaml/badge.svg?branch=main)](https://github.com/nokazn/rebooted/actions/workflows/ci.yaml)

A CLI tool that reboots your machine and runs a command once, the next time it starts up or you log in. It supports Linux and macOS.

```sh
rebooted -- sh -c 'date >> ~/rebooted.log'
```

> [!WARNING]
> This reboots immediately, without asking for confirmation. Save your work before you run it.

## Installation

With Cargo (Rust 1.87 or later):

```sh
cargo install --locked --git https://github.com/nokazn/rebooted
```

With Nix (flakes enabled):

```sh
nix profile install github:nokazn/rebooted
```

Prebuilt binaries for macOS and Linux are also available on [GitHub Releases](https://github.com/nokazn/rebooted/releases).

## Usage

```sh
rebooted [OPTIONS] -- <COMMAND>...
```

| Option | Description |
| --- | --- |
| `--dry-run` | Register the command without rebooting |
| `--label <LABEL>` | Label that identifies the registration. Generated from the command if omitted |

Even with `--dry-run`, the command is actually registered, and it runs after the next time you reboot.

```sh
# Register now, and reboot yourself later
rebooted --dry-run --label update -- sh -c 'date >> ~/rebooted.log'
```

### Writing the command

- The command does not run through a shell. Wrap it in `sh -c '...'` to use pipes, redirects, `&&` and so on.
- Environment variables such as `PATH` and the current directory are not carried over from when you register the command. Absolute paths are the safest way to refer to commands and files.

## How it works

`rebooted` registers the command in one of the following places, then reboots. The registration is removed just before the command runs, so the command is not run again even if it fails.

| Environment | Registered in | Runs at | Command output |
| --- | --- | --- | --- |
| Linux (systemd) | `~/.config/systemd/user/rebooted-<label>.service` | Login | `journalctl --user -u rebooted-<label>` |
| Linux (no systemd user session) | `@reboot` entry in your crontab | Startup | Depends on your cron configuration |
| macOS | `~/Library/LaunchAgents/com.rebooted.<label>.plist` | Login | `/tmp/rebooted-<label>.log` and `/tmp/rebooted-<label>-err.log` |

- If lingering is enabled for your user in systemd, the command runs at startup without waiting for you to log in.
- If the reboot fails, the registration is rolled back and `rebooted` exits with an error.
- The registration uses the absolute path of the `rebooted` binary. Do not move or delete the binary before the reboot.

## Canceling a registration

There is no command for this yet. Remove the registration by hand, using the label or file path shown when you registered the command.

```sh
# Linux (systemd)
systemctl --user disable rebooted-<label>.service
rm ~/.config/systemd/user/rebooted-<label>.service

# Linux (crontab): delete the line that ends with "# rebooted:<label>"
crontab -e

# macOS
rm ~/Library/LaunchAgents/com.rebooted.<label>.plist
```

## Development

`nix develop` (or `direnv allow` if you use direnv) opens a shell with the required tools.

```sh
just build  # Build
just check  # Check formatting, lint and test
just fmt    # Apply formatting
```

## Release

Update `version` in `Cargo.toml` and `Cargo.lock`, merge it to `main`, and push a tag for that version. [dist](https://github.com/axodotdev/cargo-dist) then builds the binaries and creates a GitHub release.

```sh
git tag v0.1.0
git push origin v0.1.0
```

`.github/workflows/release.yml` is generated. Edit `dist-workspace.toml` and run `dist generate` instead of editing it.

## License

[MIT](./LICENSE)
