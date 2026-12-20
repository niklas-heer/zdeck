# Status bar

Press `F2`, then `Tab` to move the bar below your prompt. Press `Enter` to keep it or `Esc` to undo the preview. Your draft stays in the editor.

For a custom layout, run `zdeck settings` and press `4`. Pick a preset or press `Enter` on a lane and type names separated by commas. The preview uses sample data. Save with `Ctrl-S` and start a new session.

You can also preview all six layouts in `zdeck setup`. **Classic** keeps the original bar. **Minimal** shows the directory, Git and exit status. **Developer** adds project tools and language versions. **Full** includes every built-in segment that needs no extra permission.

Choose **Remote** to keep the SSH indicator and shell name beside your path, with jobs and a clock on the right. **Toolchain** centers language versions and puts the Python environment beside your path. Both layouts keep Git visible when there’s room.

## Show the shell, project and clock

Add this table to `~/.config/zdeck/config.toml`, or edit the existing table.

```toml
[statusbar]
position = "bottom"
left = ["shell", "directory", "git"]
center = ["project"]
right = ["languages", "duration", "jobs", "clock"]
separator = " · "
icons = true
```

The bar sits inside the prompt. When you open a picker, the bottom bar moves below it. A foreground program gets the terminal back.

| Position | Where the bar goes |
| --- | --- |
| `top` | Above the editor. Empty lanes keep the original status line. This is the default. |
| `bottom` | Below the editor and any open panel. Setting only the position gives you the shell, directory, Git, project tools, session details and clock. |
| `both` | Original line above, configured lanes below. Empty lanes add shell, language versions, project tools and clock below. |
| `hidden` | No bar. An active X-Ray warning can still bring back the top line. |

Each lane accepts up to 16 names. Use up to 64 ASCII letters, digits, `_` or `-`. The first occurrence wins. On narrow screens, lower priority items disappear first. Warnings and failed exits take precedence over optional widgets. On short screens, the editor gets space first.

## Choose what to show

| Names | What you see |
| --- | --- |
| `shell`, `directory`, `git` | The Bash or Zsh session zdeck actually started, its current directory and Git status. |
| `venv`, `ssh` | The active Python environment and an indicator for SSH sessions. |
| `exit`, `duration`, `jobs` | Failed exit status, duration above the configured threshold and background job count. |
| `project` | Up to four tools detected from project files, such as Cargo, mise or just. |
| `languages` | Version declarations from files such as `rust-toolchain.toml`, `.node-version`, `.tool-versions` and `mise.toml`. zdeck never launches toolchains to check installed versions. |
| `clock` | Local time in hours and minutes. |
| `kubernetes` | Current context from the launcher’s `KUBECONFIG` or `~/.kube/config`. Requires `allow_kubernetes = true`. No cluster request or `kubectl` call. |
| `cpu`, `memory` | Linux system usage from `/proc`, sampled at most once every five seconds. Requires `allow_resources = true`. |
| `starship` | The first nonempty line from Starship. Requires `allow_starship = true`. |

All three permissions default to `false`. Set them inside `[statusbar]`. The settings screen never grants permissions. A widget gets an empty string for data you haven’t allowed.

## Write a Morrow widget

Create `widgets/session.mr` next to your config file. For the default location, that’s `~/.config/zdeck/widgets/session.mr`. Add `"session"` to a lane, for example `left = ["session", "directory", "git"]`.

```morrow
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let label = if ctx.is_ssh { "ssh " + ctx.shell } else { ctx.shell }
    zdeck.Segment(text: label, style: "accent", priority: 100)
}
```

Start zdeck once after changing the lane. Edit the widget while the prompt is open to see changes within about a second. A broken edit adds `!` and keeps the last working program. If the file never worked, you’ll see the widget name and `!`. Remove the file to remove the widget.

Run `zdeck widgets check ~/.config/zdeck/widgets/session.mr` to see compile errors or preview the segment with sample data. Run `zdeck plugins test ~/.config/zdeck/widgets/session.mr` to run its `test` blocks. Run `zdeck plugins editor` once so your editor understands `import zdeck` in the widgets folder ([editor support](plugins.md#editor-support)). Run `zdeck widgets iface` to print the interface your binary supports.

The [Morrow interface](../crates/zdeck-providers/status.mr) defines every field. You can use `ctx.cwd`, `ctx.branch`, `ctx.exit_code`, `ctx.duration_ms`, `ctx.jobs` and the other fields to decide what to show. Return empty text to hide a custom widget. Choose `normal`, `accent`, `muted`, `ok`, `warn` or `error` for the theme style. Higher priorities from 0 to 255 survive longer. An optional `icon` appears when icons are enabled.

Widgets cannot call host functions, read files, access the network or run programs. Each render gets 50,000 units of fuel, 1 MiB of VM memory and a call depth of 32. Source files are limited to 64 KiB. Only your widget directory supplies code. Setting `[plugins] enabled = false` disables Morrow widgets.

## Use Starship with Morrow

If you trust your Starship configuration to run in the current directory, try this layout. Starship can run [custom commands](https://starship.rs/config/#custom-commands) outside the Morrow sandbox.

```toml
[statusbar]
position = "bottom"
left = ["shell", "starship"]
right = ["duration", "jobs", "clock"]
allow_starship = true
```

zdeck finds `starship` on its startup `PATH`. It supplies the directory, last exit status, duration, job count and terminal width. Exports made later inside the hosted shell don’t change the launcher environment. zdeck strips terminal escapes and uses its own theme. A missing executable, timeout after 450 ms or empty result leaves the segment out.

To style that line yourself, save this as `widgets/starship.mr`. Delete it to restore the built-in segment. Other widgets can read `ctx.starship` when you include the segment and grant permission.

```morrow
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let color = if ctx.exit_code == 0 { "accent" } else { "warn" }
    zdeck.Segment(text: ctx.starship, style: color, priority: 140)
}
```

## Configure the bar in Morrow

If you already use `config.mr`, add a `statusbar` field to your config record. This complete example uses the session widget above.

```morrow
pub record Bar {
    position: String = "bottom",
    left: List<String> = ["session", "directory", "git"],
    right: List<String> = ["clock"],
}
pub record Config { statusbar: Bar = Bar() }
pub fn config() -> Config { Config() }
```

`config.toml` takes precedence when both files exist. With a Morrow config, `F2` changes last for the current session. Edit the source to make them permanent.
