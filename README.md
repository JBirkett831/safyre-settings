# Safyre Settings

Safyre's settings app, replacing Plasma's System Settings in a meniscus
session. The window is a drop; the sixteen pages are beads on a ring round
"Settings". Type anywhere to search pages and settings; Enter opens the
first result. Click a bead to zoom into its page; Esc, the back bead or the
outer ring goes home. Changes apply at once — except a resolution change or
turning a screen off, which goes back after 15 s unless you press Keep.

All sixteen pages are built: Wi-Fi & Network, Bluetooth, Sound, Display,
Battery & Power, Keyboard, Touchpad & Mouse, Wallpaper & Look,
Notifications, Lock & Users, Date & Time, Language & Region, Default &
Startup Apps, Printers, Updates, About.

## Where settings go

- `~/.config/safyre/settings.toml` — read by meniscus and applied live
  (see `docs/superpowers/specs/2026-12-08-safyre-settings-contract.md` in
  safyre-os). Edited one key at a time, atomically, keeping keys and
  comments it doesn't know.
- `$XDG_RUNTIME_DIR/meniscus/outputs.json` — the screens meniscus drives.
- `meniscus --list-bindings` — the shortcut list (view only).
- `brightnessctl -d apple-panel-bl`, `gsettings` (color-scheme,
  text-scaling-factor, cursor-size), `hostnamectl`, `rpm -q`.
- `~/.local/state/safyre/updates.json` — what the Updates page shows. Written
  by `safyre-updates` (`/usr/libexec/safyre-updates`, run by systemd user
  units); the page only starts those units and reads the file and PackageKit's
  and Flatpak's cached lists.

A missing tool or failed command shows as a plain sentence on its page.

## Running

    cargo build --release
    target/release/safyre-settings [--page display] [--search text] [--scroll px]

`SAFYRE_SETTINGS_PAGE=keyboard` does the same as `--page` (for screenshots).

## Code

`state` (pure, tested) → `scene` (items + click targets) → `render` (GL;
the only place `unsafe` is allowed).

- `src/page.rs` — the `Page` trait and `Job` (work for the worker thread).
- `src/ui.rs` — the widget kit: `switch`, `slider`, `choice`, `row`,
  `field`, `button(s)`, `Swatches`, `heading`, `note`, `info`, `error`,
  `ask`.
- `src/pages/` — one module per page; `pages/mod.rs` lists them all.
- `src/sys.rs` — `Sys`, the only thing that runs commands and touches
  files: `RealSys` in the app, `FakeSys` in tests.
- `src/settings.rs` — settings.toml (toml_edit) and the `Local` helper.
- `src/meniscus.rs` — outputs.json and `--list-bindings`.
- `src/install/` — the live system's **Install Safyre OS** drop
  (`safyre-install`, `install/view.rs`) and its root helper
  (`/usr/libexec/safyre-install-helper`, run through pkexec, polkit action
  `org.safyre.install`; `install/helper.rs`), which runs Anaconda hidden
  with `data/install/systemctl` (installed in
  `/usr/libexec/safyre-install/bin`) first in its PATH. Try the drop
  without root or Anaconda:

      SAFYRE_INSTALL_HELPER=target/debug/safyre-install-helper \
      SAFYRE_INSTALL_ANACONDA=$PWD/tests/fake-anaconda.sh \
      SAFYRE_INSTALL_LSBLK=tests/fixtures/lsblk-sizes.json \
      FAKE_LOG=$PWD/tests/fixtures/anaconda-ok.log target/debug/safyre-install

### Adding a page

1. Write `src/pages/<name>.rs` with a type implementing `Page` —
   `pages/touch.rs` is the smallest real one to copy.
2. Add `pub mod <name>;` in `src/pages/mod.rs` and set its entry's `make`.
3. Test it with `FakeSys` and `page::opened` / `page::send`.

## License

MIT
