# Upgrading and removing zdeck

Run `command -v zdeck` and `zdeck --version` to see which copy your shell uses. If you have more than one, update the one that appears first on your path. Keep a second terminal open while you test your new shell setup.

## Upgrade to 1.x

If you use 0.9 or later and have a config file, run `zdeck config backup` first. For older versions, copy your [config file](configuration.md#file-location) somewhere private. A clean install needs no config.

| Installation | Upgrade | Remove |
| --- | --- | --- |
| Homebrew | `brew update` then `brew upgrade niklas-heer/tap/zdeck` | `brew uninstall zdeck` |
| Arch Linux with the nheer repository | `sudo pacman -Syu nheer/zdeck` | `sudo pacman -R zdeck` |
| Nix profile | `nix profile upgrade NAME` | `nix profile remove NAME` |
| Cargo from a checkout | Check out the release tag, then run `cargo install --locked --path crates/zdeck-cli` | `cargo uninstall zdeck-cli` |
| GitHub archive | Verify the new archive and replace the old binary at the same path | Remove the binary you installed |

For Nix, substitute the name from `nix profile list`. For a system flake, update its zdeck input and rebuild with your usual command.

For an archive, download the file for your platform and `SHA256SUMS` from the [same release](https://github.com/niklas-heer/zdeck/releases). Prebuilt Linux archives require glibc 2.39 or newer. On Linux, run `sha256sum --check --ignore-missing SHA256SUMS` in the download directory and check that your file says `OK`. On macOS, compare `shasum -a 256 FILE` with the line for your download. Extract the verified archive and try its binary with `--version` before replacing your existing copy.

Start a new terminal. Run `zdeck --version`, `zdeck doctor` and `zdeck config check`. If a setting needs an update, `zdeck config migrate` previews the change. Review the [recovery instructions](recovery.md) before adding `--yes`. If you moved the binary, rerun `zdeck daily enable` for each shell where you enabled automatic startup.

## What stays compatible

During 1.x, documented config keys keep their spelling, accepted types and meaning. New settings have defaults. Changing your version alone will never enable local history, Starship, resource sampling or Kubernetes access. The [example configuration](config-v1.toml) runs through the config loader and permission checks in the test suite. You can try it from the checkout with `zdeck --config docs/config-v1.toml`.

Keep the source for your [Morrow extensions](extension-compatibility.md). If an older compiled plugin fails its contract check, reinstall the source or rebuild it for this version. Back up your state before downgrading. Older binaries may discard fields they do not recognize.

## Before removing zdeck

1. If you enabled [daily startup](daily.md), run `zdeck daily disable --shell bash` or `zdeck daily disable --shell zsh` for each shell you configured. Remove any manual launch line you added yourself. Confirm that a new terminal starts normally.
2. Run `zdeck jobs`. Let active jobs finish or stop them individually with `zdeck jobs stop ID`. Keep any logs you need.
3. To erase saved data, review `zdeck history status`, `zdeck workflow list` and `zdeck session list`. The commands `zdeck history clear`, `zdeck output clear` and `zdeck jobs clear` delete their own records. Use `zdeck workflow forget NAME` or `zdeck session forget NAME` for individual entries. Your shell and Atuin keep their own history.
4. Remove the program using the table above. Review remaining files under the zdeck directories in `$XDG_CONFIG_HOME`, `$XDG_STATE_HOME` and `$XDG_CACHE_HOME` before deleting anything. Their usual locations are `~/.config/zdeck`, `~/.local/state/zdeck` and `~/.cache/zdeck`. Keep your plugins, dotfiles and startup-file backups if you may want them again.
