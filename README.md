# tivi

Tivi is a fullscreen interface for Niri. The top bar shows the local time in 12-hour format, with Settings and Power icons on the right.

The Scope look draws the clock, levels, focus, and large icons as fine dots on true black. Warm white marks where you are, cool blue is what Tivi reports, and coral is a problem. Settings keeps its categories on the left and opens each one on the right. Small windows use a single column instead. While Tivi waits for results, grey placeholder blocks hold their place. Only those, the agent’s annotations, and activity indicators shimmer. See the [reskin study](design/reskin.html); Tivi uses direction C.

Apps in the same D-Bus session can publish StatusNotifier icons. Tivi shows them just to the left of Settings and hides the tray when empty. The icons are display-only; they don't switch windows or show app menus.

Home lists the native apps registered with Tivi and draws the current one’s icon beside the list. A blue dot at the end of a row means the app has a window open in the current Niri session. Tap Select to switch to the app or launch it. Hold Select for about half a second for **Open**, **Close**, or **Relaunch**. Close and Relaunch are available only while the app is open. They ask all matching windows to close normally; if any stay open, Tivi won’t launch another copy.

To register a native app, add `X-Tivi-AppId=your.wayland.app.id` to the `[Desktop Entry]` section of its `.desktop` file in an XDG applications directory, such as `~/.local/share/applications/`. It must match the app's Wayland ID as reported by `niri msg --json windows`. The entry needs `Type=Application`, `Name`, and a launch command. Set `Icon` to a PNG or SVG icon name in hicolor, Adwaita, AdwaitaLegacy, Papirus, or Breeze. You can also use an absolute PNG or SVG path. Tivi also draws the icon large, in dots; set `X-Tivi-Color=#RRGGBB` to draw those dots in one color. On the MeLE, use the `tivi` account's application directory or a system-wide applications directory. Tivi launches the entry with `gio`.

**Settings → Audio** shows the default PipeWire output, volume, and mute state. On the Volume row, Left and Right adjust the level by five percentage points without raising it above 100%. Mute and Unmute leave the volume unchanged. Press Escape to go back from Volume, or move to Mute and press Left to focus Back. Tivi uses WirePlumber’s `wpctl` in the user session and does not need elevated audio permissions.

Choose **Output Device** to see the current output and switch to another PipeWire output. On supported built-in sound cards, the list also offers HDMI and analog stereo profile changes. Tivi uses `pactl` for output selection and does not need elevated permissions. Some apps need playback to restart before they use the new output.

**Power** offers Sleep, Restart, and Shut Down when `systemd-logind` authorizes the current session. Choose an action to open its confirmation page. The page starts on **Back**. Select the named action again to proceed. Tivi does not bypass inhibitors or request admin authentication.

- **Wi-Fi / Network** shows wired status and Wi-Fi controls. Choose **Scan for networks**. Select a nearby network. For WPA2 or WPA3 Personal, enter the password with the on-screen keys or a physical keyboard, then choose **Connect**. On a physical keyboard, press Shift+Space to enter a space. Space on its own acts as Select. Tivi masks the password and keeps it out of the trial profile. After the trial succeeds, NetworkManager saves a private profile and briefly reconnects Wi-Fi so the connection stays up after Tivi closes. Open networks also work. Wi-Fi setup uses NetworkManager with `wpa_supplicant`. Hidden networks, enterprise Wi-Fi, and captive portals are outside this setup flow. Tivi does not change Ethernet.
- **Bluetooth** shows adapter and device status. Tivi uses BlueZ for discovery, supported pairing, and connections. If BlueZ requires an agent that is not available, Tivi reports the failure.
- **Display** opens a list for Resolution, Refresh rate, and Interface scale. The list starts at the current value. Select a different value to preview it, or press Back to cancel. Choose **Keep changes** within 15 seconds. Otherwise, Tivi restores the previous setting. Back, Revert, and a normal window close also restore it. If the display disconnects, Tivi waits for the same display before it restores the setting. A crash can interrupt recovery. No choice edits the Niri config.
- **Update** reports the Tivi version and checks for repository package updates with `checkupdates`. It never installs updates or changes release channels.

On Home, use Up and Down to move through the apps, and Up from the first app to reach the toolbar. Use Left and Right to move along the toolbar. In menus, use Up and Down to move through the actions. Press Left to focus **Back**, which is the arrow beside the page title. Press Right to return to the last focused action. Enter and Space both work as Select. Press Escape to go back.
With a mouse, click to select, right-click an app for its menu, and scroll to move through a list. Lists scroll smoothly by wheel or touchpad, and you can drag the thin bar at their edge. The mouse’s Back button goes back. On a keyboard, Tab moves between groups of controls, Page Up, Page Down, Home, and End move through a list, and the Menu key or Shift+F10 opens an app’s menu.
In detailed settings, focus **Back** to browse read-only rows with Up and Down.
A remote works if it sends equivalent keyboard events. Tivi also accepts the Linux `KEY_OK` remote button as Select. On the MeLE, the Niri bindings make Home return to Tivi and make Volume Up, Volume Down, and Mute work while another app has focus.
Once another window has focus, press Alt+Tab to return to Tivi. The arrow keys only control Tivi while it has focus.

## Voice agent

On the MeLE, tap the remote's voice button, speak, and tap again to send. Hex transcribes the speech on the device, and `agent/tivi-voice` passes the text to an OpenCode agent. The agent can open Tivi apps, press keys, click, and type through `computer-use`. It has no shell or file access. Tap the button while the agent works to stop it. After 45 seconds without a second tap, Tivi discards the recording.

Tell the agent how to behave, for example "from now on, keep answers short" or "make a skill called wind down". It saves preferences in `/var/lib/tivi/agent/AGENTS.md` and routines in `.opencode/skills/` beside it, and can edit nothing else. They apply from the next request, and deploys leave them alone. `agent/opencode.jsonc` holds the fixed prompt, model, and permissions. The conversation carries on between requests; after five quiet minutes, `tivi-voice` compacts it if it has grown past about 12,000 tokens.

`tivi overlay` draws the agent's messages above every app. It also shows the volume whenever the default output changes, and app notifications sent to `org.freedesktop.Notifications`. Notifications stack as toasts at the top right, up to four at once. Each stays about 4 seconds, or 8 if urgent. When more are waiting, the oldest leaves after 1.5 seconds. The overlay runs as its own user service, `tivi-overlay.service`, and never takes input. Its D-Bus name is `io.github.rfhold.Tivi.Overlay`; The outlines and callouts come from [Computer Use](https://git.holdenitdown.net/rfhold/computer-use), which shares the same drawing code. `agent/tivi-screen-mcp` hides the overlay while the agent looks at the screen, and moves the message to the bottom when a callout needs the top. The [first annotation study](design/agent-annotations.html) shows a heavier version of this look.

The `agent` directory holds the scripts, the OpenCode configuration, and the user services. Run `deploy-files.sh` from a copy of that directory on the MeLE to install them, then restart the OpenCode service. Hex, OpenCode, `computer-use`, and the Niri bindings are set up separately.

## Install

On an Arch-based system with Niri, import the [signing key](https://git.holdenitdown.net/api/packages/rfhold/arch/repository.key) with `pacman-key --add`, check that its fingerprint is `CCB4720047B4EC562427C25900CE9E4919AD3CB3`, and sign it with `pacman-key --lsign-key`. Add this to `/etc/pacman.conf`, then run `sudo pacman -Syu tivi`:

```ini
[rfhold.tivi.git.holdenitdown.net]
SigLevel = Required
Server = https://git.holdenitdown.net/api/packages/rfhold/arch/tivi/$arch
```

To build it yourself instead:

```sh
just package
sudo pacman -U target/packages/tivi-*.pkg.tar.zst
```

Then run `tivi setup pc` on a desktop or laptop, or `tivi setup htpc` on a TV. It shows each change and asks before making it. It writes `tivi/config.toml` and `niri/tivi.kdl` in your config directory and adds two `include` lines to `niri/config.kdl`. It also turns off the line that starts Noctalia, if there is one. If Niri rejects the result, your files go back to how they were. `tivi setup --undo` reverses all of it.

Home shows your apps as a grid of dot icons. In PC mode, Home is the desktop: it lies behind your windows on every display and lists your apps, and nothing the bar already shows. On a workspace with no windows, the keyboard controls it. Otherwise, windows keep the keyboard, and you can still click whatever part of Home shows.

The bar shows workspaces, the time, the tray, network, sound, notifications, and battery. Mod+S opens quick controls and Mod+N opens past notifications; clicking the bar does the same. Scroll over the speaker to change the volume, or right-click it to mute. Arrow keys, Enter, and Escape work in every panel, Shift+Enter opens the settings page or menu behind an item, and Delete dismisses a notification. Night light needs `gammastep`.

Mod+Space opens the launcher, and pressing it again closes it. `tivi open` does the same from a script. Type to search open windows, apps, and settings. The window you used before this one comes first, so Mod+Space then Enter switches back to it.

| Key | On a window | On an app |
|---|---|---|
| Enter | Switch to it | Open it, or switch to it if it is running |
| Shift+Enter | Open another window of that app | Open a new window |
| Ctrl+Enter | Bring it to this workspace | |
| Ctrl+W | Close it | |

The same actions are buttons along the bottom. Click an entry to open it, right-click to select it, and click outside the panel to close it. Settings pages open in their own window; `tivi network`, `bluetooth`, `display`, `audio`, `input`, `default-apps`, `idle-times`, `update`, and `power` open them directly. The [PC mode study](design/pc.html) shows where this is going; Tivi uses direction A.

Mod+V lists copied text: Enter copies an entry again and Ctrl+W removes it. The list holds the last 50 copies in memory until you log out, and leaves out anything a password manager marks as sensitive. It needs `wl-clipboard`.

Mod+Alt+L locks the screen, and so do 10 idle minutes; the displays turn off shortly after. On battery, the computer sleeps after 20 idle minutes. It always locks before sleeping. Change the times in `~/.config/tivi/config.toml`, where 0 means never:

```toml
[idle]
lock_after = 10
sleep_after = 20
```

If the lock screen ever fails to open, log in over SSH, find the session on `seat0` with `loginctl list-sessions`, and run `loginctl unlock-session` with its number.

Settings covers the network, Bluetooth, displays, sound, keyboard, touchpad, mouse, default apps, and lock and sleep times. A display change goes back by itself after 15 seconds unless you keep it. Tivi saves what you choose in `niri/tivi-displays.kdl` and `niri/tivi-input.kdl`, next to your own Niri files, and never edits your settings in those. While a section such as `touchpad` is in Tivi's file, it replaces yours, starting from a copy of it. `tivi setup --undo` deletes both files.

Mod+Shift+Q opens the power page and Mod+Shift+S opens settings. The launcher also finds Lock, Sleep, and Log Out. When an app wants administrator rights, Tivi asks for your password. The volume, microphone, brightness, and media keys work on the lock screen too.

Windows get thin borders in Tivi's colours, bright on the one in use. `niri/tivi.kdl` comes last in your Niri config, so it wins over your own borders. To change them, put them in a file of your own and `include` it below the `tivi.kdl` line.

Mod+Shift+T switches between PC and HTPC mode without logging out. So do the **HTPC mode** tile in quick controls, the launcher, the power page in either mode, and `tivi mode htpc|pc|toggle`. Your apps stay open, but notification history starts again. HTPC mode does not lock the screen when idle or before sleep; Mod+Alt+L still locks it. To keep automatic locking in both modes, set `idle_lock = true` as below.

A mode is a set of defaults. Override any of them in `~/.config/tivi/config.toml`, then restart Tivi:

```toml
mode = "pc"

[flags]
volume_display = false
```

| Flag | `htpc` | `pc` | Effect |
|---|---|---|---|
| `fullscreen_home` | true | false | Home covers the screen instead of opening as a window |
| `summoned` | false | true | `tivi open` shows the launcher panel instead of Home, and it closes after use |
| `all_apps` | false | true | Home lists every installed app, not only those registered with Tivi. With none registered, it lists them all either way |
| `desktop` | false | true | Home is the desktop, behind every window. With `bar`, it lists only apps |
| `bar` | false | true | Tivi shows its bar and panels |
| `notifications` | true | true | The overlay shows app notifications |
| `volume_display` | true | true | The overlay shows volume changes |
| `idle_lock` | false | true | Tivi locks the screen when idle and before sleep |
| `admin_prompts` | false | true | Tivi asks for the password when an app wants administrator rights |
| `clipboard_history` | false | true | Tivi remembers copied text until logout |
| `desktop_settings` | false | true | Settings includes input, default apps, and lock and sleep times |

Only one desktop shell can run at a time. `tivi setup` keeps Noctalia from starting, and `tivi setup --undo` lets it start again. Log out and in after either one. Turn off any other shell yourself.

## Publish

Raise the version in `Cargo.toml`, or `release` in `packaging/version.sh`, and commit. Then run `just package` and, with `FORGEJO_ACCESS_TOKEN` set, `just publish linux`. A published version cannot be replaced.

## Develop

Tivi draws on the GPU through Vulkan. Without a Vulkan driver it falls back to the CPU, which cannot scroll smoothly on a 4K display. Set `ICED_BACKEND=tiny-skia` to force the CPU.

From a Niri session, run `cargo run`. Use Niri’s close-window shortcut (default `Mod+Q`) to exit. `just check` runs the formatter, lints, and tests.
