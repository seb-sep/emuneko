# Controls, Input, and Configuration

## Input

emuneko requires the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
for real press/release events, and exits with an explanation if the terminal
doesn't answer its support query (`CSI ? u`). Supported by kitty, Ghostty, foot,
Alacritty (0.13+), WezTerm (with `enable_kitty_keyboard = true`) and others.

There is no TUI library: `src/term.rs` handles raw mode, the alternate screen,
window size and a single startup probe (graphics queries, `CSI ? u`, then a DA1
sentinel), and `src/input/kitty.rs` decodes kitty key events into emuneko's own
types.

- **Flags** 1 | 2 | 4 | 8 (`CSI > 15 u`): disambiguate, report
  press/repeat/release, report alternate keys, report every key (including
  Enter/Tab/Backspace and bare modifiers) as an escape code. Popped on exit
  (before leaving the alternate screen, since kitty keeps one flag stack per
  screen).
- **Physical keys**: bindings use the *base layout key* (the key's position on a
  US layout) when the terminal sends one, so WASD and Z/X keep their shape on
  AZERTY, Dvorak, etc. Without it, the key code is used.
- **Edges only**: the decoder emits key down/up; key repeat is dropped.
- **Per-frame sampling** (`src/input/mod.rs`): a button counts as pressed for a
  frame if its key is held, or was pressed since the previous frame, so a tap
  shorter than one frame still reaches the game.

Physical keys are tracked rather than buttons, so holding Right + D and
releasing one keeps the D-pad held. Focus-change reporting is enabled, and
losing focus clears all held keys (release events for keys let go in another
window never arrive). Hotkeys never reach the pad. The status line shows the
held buttons.

| Button | NES and GBA | SNES |
|---|---|---|
| D-pad | Arrows / WASD | Arrows / WASD |
| A | X / K | X / K |
| B | Z / J | Z / J |
| X | | I |
| Y | | U |
| L | U / C (GBA) | Y / C |
| R | I / V (GBA) | O / V |
| Start | Enter | Enter |
| Select | Space / Backspace / Shift | Space / Backspace / Shift |

`P` pause (shows the controls overlay) · `R` reset · `fast_forward` (no default
key) hold for 4x speed · `Tab` toggle stats line · `T` take a snapshot · `F6`
next disc · `F7` next layout · `Q` / `Esc` / `Ctrl-C` quit (press again to
confirm).

Run `emuneko config guide` for the full default bindings of every console
(including Genesis, PS1, and NDS).

To debug a lost or stuck button, `EMUNEKO_INPUT_LOG=/tmp/input.log emuneko ...`
logs every read from the terminal (the raw bytes and the key events decoded from
them) and every change in the pad the game sees, with times and frame numbers.

## Changing controls & configuration

Settings and key bindings live in `~/.emuneko/config.toml` (or `--config PATH`),
per console. With no file, everything has its built-in default. The file is TOML
and every entry is optional:

```toml
[snes.bind]
y = "j"
b = "k"
x = "u"
a = "i"
```

`emuneko config guide` has the steps, every button and key name, and the
defaults. It's written so a coding agent can do this for you: ask it to run that
command and set up the controls you want.

[`config.example.toml`](../config.example.toml) is the full default file, with
comments; `emuneko config init` writes exactly that to `~/.emuneko/config.toml`
(a unit test keeps the two identical). The `config` subcommands:

```sh
emuneko config init [--force]     # write the default config; never overwrites without --force
emuneko config validate           # check it; prints "OK: PATH" or every error with its line, exits 1 on error
emuneko config show               # the file merged over the defaults, as TOML marking each value's source
emuneko config guide              # every section, key, value and default, key names and the rules
emuneko config edit               # open it in $VISUAL / $EDITOR / vi (creating the defaults first), then validate it
```

Each takes `--config PATH` to use another file. `validate` checks everything a
run would, for every console at once: TOML syntax, unknown sections, keys,
commands, buttons and key names, duplicate keys, and graphics values. With no
file it says the defaults are in use, which is valid. `edit` runs the editor
through `sh`, as git does, so `EDITOR="code --wait"` works; once the editor
exits it validates the file and exits 1 if it's broken. `show` prints valid TOML
that can be copied into a config: values from the file are marked
`# from file, line N`, the rest `# default`; a default that lost keys to another
binding says which and where. A ROM file literally named `config` runs with
`emuneko ./config`.

A binding is a single physical key, named by its unshifted US-layout character
(`x`, `1`, `/`, `space`) or by name (`enter`, `up`, `f5`, `kp0`, `leftshift`, or
`shift` for either side); web `KeyboardEvent.code` names like `KeyX` and
`ArrowUp` work too. There are no modifier combos. Setting a command or button
replaces its defaults, and keys you assign are removed from the defaults you
didn't touch. Otherwise a key bound twice is an error naming both lines. Ctrl-C
always quits.
