# Config recovery

`zdeck config` checks, backs up, restores and migrates your [settings file](configuration.md). Use it when zdeck warns about the config, before you edit it by hand, or after an upgrade.

```sh
zdeck config check            # report problems, change nothing
zdeck config backup           # save a copy of the config
zdeck config restore          # list backups
zdeck config restore latest   # preview a restore
zdeck config migrate          # preview migrations
```

Only `restore` and `migrate` change the config, and only when you add `--yes`. Without it they print what they would do and exit.

Every command acts on the default config: `$XDG_CONFIG_HOME/zdeck/config.toml`, or `~/.config/zdeck/config.toml`. When only `config.mr` exists, they use that. To work on another file, add `--config <path>` (or `--config=<path>`) after the command:

```sh
zdeck config check --config ~/dotfiles/zdeck/config.toml
```

## Safety rules

- **A backup comes first.** `restore --yes` and `migrate --yes` save the current file before they replace it.
- **Comments and unknown keys stay.** Migrations edit single values in place. Keys zdeck does not use are reported and kept.
- **No symlinks.** `restore` and `migrate` refuse to replace a config that is a symlink, which dotfile managers often create. Pass `--config` with the real file instead. `check` and `backup` read through the link.
- **No lost edits.** zdeck writes a new file next to the config and renames it into place. If the config changed while the command ran, nothing is written and you can run the command again.
- **No secrets in output.** Abbreviations and history filters can hold tokens, so output names keys and line numbers but never prints values from the file.
- **Behavior stays the same.** zdeck loads the config before and after a migration and refuses to write if anything zdeck would do differs.

## Check

`zdeck config check` reports:

| Severity | Examples |
| --- | --- |
| error | Invalid TOML (with line and column), a value of the wrong type, an invalid `[statusbar]`, a path that is not a regular file, a file over 1 MiB |
| warn | Keys zdeck does not use, abbreviations zdeck skips, a theme that cannot load, a file other users can change, temporary files left by an interrupted save |
| info | No config file, so zdeck uses defaults |

It also lists pending migrations and the number of backups. `check` exits with status 1 when it finds an error. Add `--json` for a machine-readable report with the same findings.

When only `[statusbar]` is invalid, zdeck still loads your other settings and resets the status bar to its defaults. Any other error makes zdeck ignore the whole file.

## Backup

`zdeck config backup` copies the config into a `backups` folder next to it:

```text
~/.config/zdeck/backups/config-20261214T101500Z.toml
```

The name holds the UTC time of the backup. Backups are readable only by you (mode `0600`, folder `0700`). zdeck never overwrites or deletes a backup. If the newest backup already matches the config, `backup` says so and writes nothing.

## Restore

```sh
zdeck config restore                                  # list backups, oldest first
zdeck config restore latest                           # preview the newest backup
zdeck config restore config-20261214T101500Z.toml     # preview a named backup
zdeck config restore latest --yes                     # restore it
```

The preview lists which keys the restore adds, removes or changes. zdeck refuses to restore a backup it could not load, and refuses to mix TOML and Morrow files. You can also pass a path to another config file, such as `./old-config.toml`, instead of a backup name.

To repair a broken config, run `zdeck config restore latest --yes`. The broken file is saved as a backup first, so you can still copy pieces out of it.

## Migrate

`zdeck config migrate` rewrites older or unclear spellings to the current form. zdeck already reads the old forms, so migrating is optional. It makes the file match the documentation.

| Key | Migration |
| --- | --- |
| `[plugins] allow_capabilities` | Replace full binding names such as `zdeck.git_branches` (the only form before zdeck 0.4) with short names such as `git_branches`, and drop duplicates |
| `cobra_complete` | Add `cobra_complete = "allowlist"` when only `cobra_allowlist` is set. A list on its own already turns on allowlist mode |
| Numeric limits | Replace out-of-range numbers, such as `max_menu_rows = 100`, with the value zdeck uses after clamping (`30`) |

Run it twice and the second run reports that the file is up to date. `migrate` only rewrites `config.toml`. A Morrow `config.mr` is a program, so `check` validates it but `migrate` leaves it alone.
