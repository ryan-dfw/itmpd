# itmpd

An album-oriented MPD client for the terminal. Album view only, sorted by
Sort Artist then Sort Album. Playing an album replaces the queue with that
album alone, so playback never runs into the next one.

```sh
cargo install --path .          # itmpd
cargo install --path ../pvplay  # optional: started and stopped with itmpd
itmpd
```

## Keys

| Key | Action |
|-----|--------|
| Arrows | Move between albums (tracks, when an album is open) |
| Enter | Play the album, or the selected track and the rest of its album |
| Shift+Enter / Tab | Open or close the album |
| Space | Play / pause |
| Cmd+→ / Cmd+← (or Shift+→ / Shift+←) | Next / previous track |
| Cmd+↑ / Cmd+↓ (or Shift+↑ / Shift+↓) | Volume |
| `/` | Jump: artist name first, then album title. Enter jumps, Esc cancels |
| Esc | Close the album |
| q | Quit |

Shift+Enter and the Cmd keys need a terminal that reports them (the kitty
keyboard protocol); the Tab and Shift alternatives always work.

## Environment

| Variable | Default | |
|----------|---------|-|
| `MPD_HOST`, `MPD_PORT` | `127.0.0.1`, `6600` | |
| `ITMPD_IMAGES` | `iterm2` | `kitty`, `sixel`, `halfblocks`, or `auto` |

If `pvplay` is on `PATH` and not already running, itmpd starts it and stops
it on exit. Its output goes to `$TMPDIR/itmpd-pvplay.log`.
