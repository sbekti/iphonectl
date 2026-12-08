# iphonectl

Let an AI agent use a real iPhone, and watch it do so from your browser.

`iphonectl` runs on the Mac your iPhone is connected to. It gives agents a set of
[MCP](https://modelcontextprotocol.io) tools to see the screen and act on it, and it serves a live view of the
phone that you can use like iPhone Mirroring. Nothing is installed on the phone, and you don't need Xcode, an
Apple ID or a developer account: it talks to the developer services iOS already has, the same ones Xcode uses.

- **Agent tools over MCP:** screenshots, the list of elements on screen, taps, swipes, typing, buttons,
  scrolling, apps, links and a simulated location, alone or several in one call. Elements can be pressed,
  scrolled and adjusted the way VoiceOver does it, which doesn't depend on timing or exact positions.
- **A live viewer in the browser:** the phone's screen as video, with touch, pinch, keyboard and buttons
  passed through as they happen.
- **USB or Wi-Fi,** and plain HTTP on your own machine or HTTPS on your network.
- **One small binary,** with a single access token and nothing else to configure.

It needs iOS 27 or later, and macOS on the computer the phone connects to.

> iphonectl relies on private iOS services that Apple doesn't document. It isn't affiliated with Apple, and an
> iOS update can break it.

## Getting started

You need a Mac and an iPhone on iOS 27 or later, connected with a data cable.

1. Install `iphonectl`. On a Mac with Apple silicon, download the latest release into `~/.local/bin`:

   ```sh
   mkdir -p ~/.local/bin
   curl -fsSL https://github.com/sbekti/iphonectl/releases/latest/download/iphonectl_darwin_arm64.tar.gz \
     | tar -xz -C ~/.local/bin iphonectl
   ```

   Add `~/.local/bin` to your `PATH` if it isn't there yet. The binary isn't signed with an Apple Developer
   ID. A file downloaded with `curl` isn't quarantined, so macOS runs it, but one downloaded with a browser is
   refused until you run `xattr -d com.apple.quarantine iphonectl` on it.

   To build it yourself instead, you need the Xcode Command Line Tools (`xcode-select --install`) and Rust.
   This installs it into `~/.cargo/bin`:

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
   git clone https://github.com/sbekti/iphonectl
   cd iphonectl
   cargo install --path .
   ```

2. Get the phone ready. Plug it in, unlock it, and run:

   ```sh
   iphonectl setup
   ```

   `setup` asks the phone to trust this Mac if it doesn't yet (tap **Trust** on the phone), checks Developer
   Mode, and mounts the developer disk image. If Developer Mode is off, it makes the switch appear under
   **Settings > Privacy & Security > Developer Mode**. Turn it on, let the phone restart, and run `setup`
   again. After that, the server mounts the image by itself whenever it needs to, for example after a restart.

3. Start the server:

   ```sh
   iphonectl serve
   ```

   It runs in the foreground and logs to the terminal; Ctrl-C stops it. To keep it running after you log out
   of an SSH session, start it in `tmux` or `screen`, or have it start when you log in. [Examples](#examples)
   shows both. Add `--log-level debug` for more detail.

4. Watch the phone: run `iphonectl view` and open the link it prints. See [Watching the screen](#watching-the-screen).

## Connecting an agent

Any agent that speaks MCP over streamable HTTP can use the phone. It needs the server's address,
`http://127.0.0.1:8765/mcp`, and the access token, sent as `Authorization: Bearer <token>`.

1. **Reach the server.** If the agent runs on another machine, forward the port to the Mac over SSH, so the
   server stays private to the Mac:

   ```sh
   ssh -f -N -L 8765:127.0.0.1:8765 you@your-mac
   ```

2. **Put the token in an environment variable** in the shell that starts the agent, so it stays out of config
   files:

   ```sh
   export IPHONECTL_TOKEN="$(ssh you@your-mac '~/.local/bin/iphonectl token')"
   ```

   Use `~/.cargo/bin/iphonectl` if you built it yourself. On the Mac itself, that's
   `export IPHONECTL_TOKEN="$(iphonectl token)"`.

3. **Register the server with your agent.** Here's how for a few common ones. Then start a new session and
   check that the `iphone` tools are listed.

### Codex

```sh
codex mcp add iphone --url http://127.0.0.1:8765/mcp --bearer-token-env-var IPHONECTL_TOKEN
```

Or in `~/.codex/config.toml`:

```toml
[mcp_servers.iphone]
url = "http://127.0.0.1:8765/mcp"
bearer_token_env_var = "IPHONECTL_TOKEN"
```

### opencode

In `opencode.json`:

```json
{
  "mcp": {
    "iphone": {
      "type": "remote",
      "url": "http://127.0.0.1:8765/mcp",
      "headers": { "Authorization": "Bearer {env:IPHONECTL_TOKEN}" },
      "oauth": false
    }
  }
}
```

`"oauth": false` stops opencode from trying to sign in with OAuth first. Newer opencode releases nest servers
one level deeper, under `"mcp": { "servers": { ... } }`.

### Claude Code

```sh
claude mcp add --transport http iphone http://127.0.0.1:8765/mcp \
  --header "Authorization: Bearer $IPHONECTL_TOKEN"
```

This stores the token's current value, so run it again after `iphonectl token --new`.

### Other agents

Most MCP clients take a configuration like this, under whatever key they use for servers. If they can read an
environment variable, use that rather than pasting the token.

```json
{
  "iphone": {
    "type": "http",
    "url": "http://127.0.0.1:8765/mcp",
    "headers": { "Authorization": "Bearer <token>" }
  }
}
```

### Checking the connection

```sh
curl -s http://127.0.0.1:8765/mcp \
  -H "Authorization: Bearer $IPHONECTL_TOKEN" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status","arguments":{}}}'
```

It answers with the phone's name, iOS version and screen size. A `401` means the token is wrong or was
replaced. "Connection refused" means `iphonectl serve` isn't running, or the SSH tunnel is closed.

### Tips for agents

These habits make an agent fast and reliable, and are worth putting in its instructions:

- **Look before acting.** `list_elements` lists what's on screen with the point to tap each, and costs far
  fewer tokens than a screenshot. Take a `screenshot` when the look matters, or when an element is listed
  without a position.
- **Look with the action.** Add `then: "elements"` to an action to get the settled screen back in the same
  reply, instead of making a separate call.
- **Go straight there.** `launch_app` and `open_url` beat hunting through the Home Screen.
  `open_system_view` opens Control Center, Spotlight and the others.
- **Tap by name or number.** `tap_element` with the text a button shows, or with `ref` and the number
  `list_elements` gives it, is more robust than coordinates. Use `tap` when there's no element to name.
- **Act in one go.** When the next few steps are clear, such as tapping a field, typing and submitting, put
  them in one `batch` and add `then` to the last step.
- **Scroll with `scroll`.** It moves a page at a time and says when there's no more. To reach something further
  down a list, use `tap_element` with `scroll: true`. Keep `swipe` for gestures, such as dragging or flicking
  through photos.
- **Wait for results; don't sleep.** `wait_for_text` waits for what should appear next, or for a loading
  message to go away.
- **Typing:** tap the field first, then `type_text`, then `press_key` with `return` to submit. Set `replace` to
  type over what's already there.
- **A locked phone** shows the lock screen. Ask a person to unlock it rather than entering a passcode.
- **After an error,** it's safe to read the screen again, but check it before repeating a tap.

Requests that work well:

- "Open Clock, switch to the stopwatch and start it."
- "Open https://example.com in Safari and tell me the page's heading."
- "In Settings, find the iOS version and tell me what it is."

## Examples

### The phone on a Mac, the agent on your laptop

The phone stays plugged into the Mac and the agent runs on your laptop. The server listens only on the Mac's
loopback address, and the laptop reaches it through SSH.

On the Mac, start the server in `tmux` so it keeps running after you disconnect:

```sh
tmux new -s iphonectl
iphonectl serve --wifi
```

Press Ctrl-B and then D to leave it running. `tmux attach -t iphonectl` brings it back, and Ctrl-C stops it.
`--wifi` is optional. It lets you unplug the phone later, as [Without the cable](#without-the-cable) explains.

On the laptop, forward the port and put the token in an environment variable:

```sh
ssh -f -N -o ExitOnForwardFailure=yes -L 8765:127.0.0.1:8765 you@your-mac
export IPHONECTL_TOKEN="$(ssh you@your-mac '~/.local/bin/iphonectl token')"
```

`-f -N` runs the forward in the background without a remote shell. With `ExitOnForwardFailure`, `ssh` gives up
instead of running without the forward when port 8765 is already taken on the laptop. The forward lasts until
you kill that `ssh` process, for example with `pkill -f 'L 8765:127.0.0.1:8765'`.

Then register the server with your agent. For Claude Code:

```sh
claude mcp add --transport http iphone http://127.0.0.1:8765/mcp \
  --header "Authorization: Bearer $IPHONECTL_TOKEN"
```

[Checking the connection](#checking-the-connection) tests the whole path. To watch the phone from the laptop's
browser, ask the Mac for a viewer link. It points at `127.0.0.1:8765`, which the forward already carries:

```sh
ssh you@your-mac '~/.local/bin/iphonectl view'
```

### Starting the server when you log in

A LaunchAgent starts the server when you log in to the Mac, and starts it again if it stops. Run this on the
Mac, in a shell where `iphonectl` works. It writes a LaunchAgent for the `iphonectl` on your `PATH` and loads
it:

```sh
cat > ~/Library/LaunchAgents/local.iphonectl.plist <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.iphonectl</string>
  <key>ProgramArguments</key>
  <array>
    <string>$(command -v iphonectl)</string>
    <string>serve</string>
    <string>--wifi</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardErrorPath</key>
  <string>$HOME/Library/Logs/iphonectl.log</string>
</dict>
</plist>
EOF
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.iphonectl.plist
```

The server logs to `~/Library/Logs/iphonectl.log`. It runs only while you're logged in to the Mac. After you
update iphonectl, restart it with:

```sh
launchctl kickstart -k gui/$(id -u)/local.iphonectl
```

To remove it, unload it and delete the file:

```sh
launchctl bootout gui/$(id -u)/local.iphonectl
rm ~/Library/LaunchAgents/local.iphonectl.plist
```

Reach it from your laptop with the SSH forward from the previous example.

## Watching the screen

On the Mac, run `iphonectl view`. It prints a link that signs a browser in. The link works once, within two
minutes. Open it in Chrome or Edge on macOS or Windows. You stay signed in until you close the browser, for up
to 12 hours. Opening `http://127.0.0.1:8765/view` without a link shows a form where you can paste the access
token instead.

The viewer works much like iPhone Mirroring and Xcode's Simulator. Touches and keys reach the phone as they
happen, so the screen follows the pointer.

| To | Do this |
| --- | --- |
| Tap, long-press, swipe | Click, hold, or drag on the screen |
| Scroll | Use the mouse wheel or trackpad over the screen |
| Pinch | Hold Option and drag, or pinch on the trackpad. Option shows where the two fingers will land |
| Move two fingers together | Hold Option and Shift and drag. Without pressing, Option-Shift moves the pinch's center |
| Use more fingers | Touch the screen with them, on a touchscreen |
| Type | Click the screen, then type. Keys go to the phone as from a hardware keyboard, including ⌘ shortcuts such as ⌘A and ⌘V; hold a letter for its accents |
| Go to the Home Screen | ⌘1 (Ctrl+1 on Windows) |
| Open the App Switcher, Spotlight, Control Center | ⌘2, ⌘3, ⌘4 |
| Outline what's under the pointer | ⌘I turns the inspector on and off |
| Save a screenshot | ⌘S |
| Keep agents from touching or typing while you work | The pause button. It lifts when you press it again or close the viewer |
| Lock, change the volume, open Notification Center, sign out | The ⋯ menu. Hold a button to keep it pressed, for example Lock for Siri |

⌘V pastes the phone's own clipboard. The browser keeps ⌘Q, ⌘W, ⌘T, ⌘N and ⌘R (Ctrl on Windows).

While you hold the screen, a key or a button in the viewer, agent input waits: the tools answer with an error
asking the agent to try again once you let go.

The phone sends its screen as HEVC (H.265) video, and the page decodes it with WebCodecs. That needs a browser
with HEVC decoding: Chrome and Edge have it on macOS and Windows, but usually not on Linux, and Firefox doesn't.
WebCodecs also only works on `localhost` or `https` pages, so use the SSH tunnel or serve HTTPS.

While someone is watching, the phone streams continuously and won't lock itself. The stream stops when the last
viewer closes the page.

### From another machine on your network

Serve HTTPS on the Mac's network address, and print a link for that address:

```sh
iphonectl serve --listen 192.168.1.20:8765 --tls
iphonectl view --tls --listen 192.168.1.20:8765
```

With `--tls` alone, the server makes a self-signed certificate in memory each time it starts, and writes
nothing to disk. Browsers warn about it once per start. The server logs its SHA-256 fingerprint, so you can
check it matches the one the browser shows before you continue. Listening on a specific address rather than
`0.0.0.0` puts that address in the certificate, which saves a second warning about the name.

For a certificate browsers trust without a warning, pass your own PEM files, for example from mkcert,
`tailscale cert` or an ACME client:

```sh
iphonectl serve --listen 192.168.1.20:8765 --tls-cert mac.pem --tls-key mac-key.pem
```

A certificate that names a host rather than an address, such as one from `tailscale cert`, needs the link to
use that name: add `--host mac.tailnet.ts.net` to `iphonectl view`.

MCP clients check certificates too, so they'll refuse the self-signed one. Keep agents on `127.0.0.1` through
the SSH tunnel, or give the server a certificate they trust.

## Without the cable

`iphonectl serve --wifi` also reaches the phone over Wi-Fi while it's unplugged, as long as the phone and the
Mac are on the same network. Plug the phone in once while the server runs with `--wifi`: it then turns on the
phone's Wi-Fi connections, the same switch as Finder's **Show this iPhone when on Wi-Fi**. When the cable is
in, the server uses USB, which is faster.

To turn it off again, untick that box in Finder and run the server without `--wifi`, which would otherwise
turn the switch back on whenever the phone is plugged in.

A few things to know:

- A locked phone leaves Wi-Fi after about 30 seconds, and comes back within seconds of being unlocked. The
  request in flight fails, and the next one reconnects.
- A connection made over Wi-Fi stays on Wi-Fi until it drops, even if the cable goes back in.
- Over Wi-Fi, iphonectl can't confirm it's talking to your phone, because the idevice library doesn't check
  the certificate the phone presents. Something on the same network posing as the phone could see what the
  server sends it, such as text an agent types, though it couldn't control the real phone. Use `--wifi` on
  networks you trust.

## Tools

| Tool | What it does |
| --- | --- |
| `status` | The phone's name, model, iOS version, screen size in points, and the app in front |
| `screenshot` | The screen, one pixel per point, as JPEG; `format: "png"` for an exact image, `region` (`x`, `y`, `width`, `height` in points) for just part of it, and `marked: true` to outline the listed elements with their numbers |
| `list_elements` | The buttons, text and other elements on screen, in reading order, each with its number and the point to tap it. Text that spans lines is joined onto one line, and the on-screen keyboard's keys are named together |
| `tap` | Tap at `x`, `y`; `count` taps that many times in quick succession, 2 for a double tap |
| `long_press` | Touch and hold at `x`, `y` for `duration_ms` (default 1000) |
| `swipe` | Drag from `from_x`, `from_y` to `to_x`, `to_y` over `duration_ms` (default 300); `hold_ms` holds still first, to pick up an app icon or a list row |
| `tap_element` | Press the element showing `text`, or numbered `ref` in a listing, through accessibility as VoiceOver does; an exact label wins over one that only contains it. `kind` narrows the text search, such as `"Button"`, and `scroll: true` scrolls down to find it |
| `scroll` | Scroll a page `down`, `up`, `left` or `right`, in the middle of the screen or `within` the area showing some text; says when it can't go further |
| `adjust` | Move the slider, stepper or picker showing `text` `up` or `down` by `steps` (default 1), and say what it shows after |
| `go_back` | Go back, or close what's on top such as a sheet, as VoiceOver's two-finger scrub does |
| `type_text` | Type `text` into whatever has focus, then say what the field shows; `replace` types over the field's text, and empty `text` clears it. Password fields aren't read back |
| `press_key` | Press `return`, `delete`, `tab`, `escape`, `up`, `down`, `left` or `right` |
| `press_button` | Press `home`, `lock`, `volume_up` or `volume_down` |
| `open_system_view` | Open `app_switcher`, `control_center`, `notification_center` or `spotlight`. Spotlight opens from the Home Screen, so it leaves the app that was showing |
| `wait_for_text` | Wait up to `timeout_ms` (default 5000) for `text` to appear, or with `until: "disappears"`, to go |
| `list_apps` | The installed apps and their bundle IDs |
| `launch_app` | Open `app` (its name or bundle ID), or bring it to the front |
| `kill_app` | Quit `app` |
| `open_url` | Open `url` in the app that handles it; web addresses open in Safari |
| `set_location` | Make the phone report `latitude`, `longitude` as its location, until `clear_location`. The phone keeps it even if the server stops |
| `clear_location` | Let the phone report its real location again |
| `batch` | Run up to 20 action tools in order, given as `steps` such as `[{"tap_element": {"text": "Search"}}, {"type_text": {"text": "coffee\n"}}]`, stopping at the first that fails |

Coordinates are in points from the top-left corner of the screen as it's turned, the same as the pixels in a
screenshot. In landscape the screenshot is wide, and taps follow it.

Every tool that acts on the phone takes an optional `then`, either `"elements"` or `"screenshot"`. After the
action, the server waits for the screen to stop changing, for up to about 3 seconds, and returns it in the
same reply. The reply says if the screen was still changing.

An element keeps its number for as long as it stays on screen, so a number from an earlier listing still
works. Once the element is gone, its number matches nothing; numbers aren't given to other elements.

## Commands

| Command | What it does |
| --- | --- |
| `iphonectl list` | Lists the iPhones the Mac can reach, and whether over USB or Wi-Fi |
| `iphonectl setup` | Pairs with the phone if needed, then gets it ready to be controlled |
| `iphonectl serve [--listen ADDR] [--tls] [--tls-cert PATH --tls-key PATH] [--wifi]` | Runs the server in the foreground: MCP at `/mcp`, the viewer at `/view` |
| `iphonectl token [--new]` | Prints the access token; `--new` replaces it |
| `iphonectl view [--listen ADDR] [--tls] [--host NAME]` | Prints a one-time link to watch the phone in a browser |

Running `iphonectl` alone shows help. Every command takes `--udid <UDID>` to pick a phone when more than one
is attached, and `--log-level error|warn|info|debug|trace` (default `info`). Logs go to standard error.

## Security

- **One access token** protects everything. It lives in your user's config folder, readable only by you, and
  MCP clients send it in an `Authorization: Bearer` header. It never appears in a URL.
- **A browser never keeps the token.** It signs in once, with a one-time link or by pasting the token, and
  gets a session cookie in exchange. Sessions end when the browser closes, after 12 hours, on Sign out, when
  the server restarts, or when the token is replaced. The viewer only accepts requests from its own pages.
- **`iphonectl token --new`** replaces the token. A running server switches to the new one right away and
  signs every viewer out, so update your MCP clients afterward.
- **By default the server listens on `127.0.0.1` only.** To use it from elsewhere, prefer an SSH tunnel, or
  serve HTTPS with `--tls`.

## How it works

Since iOS 17, developer services sit behind a tunnel: a small TCP/IP network that runs inside one lockdown
connection, over USB or, through Apple's usbmuxd, over Wi-Fi. iphonectl opens that tunnel in-process with the
[idevice](https://github.com/jkcoxson/idevice) library, so it needs no root access and no extra network
interface. Inside the tunnel it uses:

- `screencaptureservice` for screenshots
- the CoreDevice HID services for touches, keys and buttons
- the CoreDevice app service to launch and quit apps and open links
- the accessibility service (`remoteAXService`) to read the elements on screen, and to press, scroll and
  adjust them as VoiceOver does
- the display service, for the live video in the viewer
- the instruments service (`dtservicehub`), to set the location the phone reports
- `cryptexd`, to mount the developer disk image that holds the HID services

Outside the tunnel, lockdown's installation proxy lists the apps, and SpringBoard says which way the screen is
turned.

The developer disk image is downloaded once from the
[DeveloperDiskImage](https://github.com/doronz88/DeveloperDiskImage) mirror at a fixed commit. Each file is
checked against a SHA-256 hash in [`src/ddi.rs`](src/ddi.rs) before it's used, and iOS checks Apple's
signature when it mounts the image.

## Limitations

- `type_text` types only what's on a US keyboard, and assumes the phone's hardware keyboard layout is US
  English, the default. Accented letters and emoji are refused.
- Elements from other processes, such as Home Screen widgets, are listed without a position, because theirs
  are relative to a view iphonectl can't see. Web pages are the exception. Take a screenshot to find them.
- `list_elements` reads at most 400 elements in 4 seconds, and says when it stopped early.
- Some views ignore `go_back`, such as X's photo viewer. Tap the app's own Back or Close button instead.
- Only one program can hold the phone's tunnel at a time. Running Xcode's device tools, or another copy of
  iphonectl, disconnects the server. It reconnects on the next request.
- When the connection drops, because the cable was pulled or the phone restarted, an action in flight fails
  and isn't retried, since repeating a tap could do something twice. A look at the screen, such as
  `list_elements` or `screenshot`, is tried once more on a new connection.
- Apps that can show over the lock screen, like Clock, may be reopened by iOS right after `kill_app` while the
  phone is locked.
- Mounting the developer disk image usually takes seconds. If it was unmounted while the phone stayed on, the
  phone can take several minutes to mount it again.

## Development

The code builds and its unit tests run on macOS and Linux. Anything that talks to a phone needs the Mac it's
connected to.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

### Releasing

Set `version` in `Cargo.toml`, check the build on the Mac and the phone, then push a matching tag:

```sh
git tag v0.2.0
git push origin v0.2.0
```

The [release workflow](.github/workflows/release.yml) runs these checks again on GitHub's Apple silicon
runner. It then publishes `iphonectl_darwin_arm64.tar.gz` and its `checksums.txt` as a GitHub release, and
writes the `iphonectl` cask in the private `sbekti/homebrew-tap`. For the cask, the repository needs the
`HOMEBREW_PUBLISHER_CLIENT_ID` variable and the `HOMEBREW_PUBLISHER_PRIVATE_KEY` secret of the GitHub App
that publishes to the tap. If the run fails, fix the cause and run it again: it replaces the release's files.

The main pieces live in `src/`:

| Path | What's there |
| --- | --- |
| `main.rs` | The command line |
| `device.rs`, `tunnel.rs`, `ddi.rs` | Finding and pairing the phone, the CoreDevice tunnel, and the developer disk image |
| `link.rs`, `phone/` | One connection to the phone and the requests made over it |
| `hid.rs`, `keyboard.rs`, `live.rs` | Touches, keys and buttons, including live input from the viewer |
| `ax/`, `refs.rs` | The accessibility service: its message format, reading and acting on elements, and their numbers |
| `screen.rs`, `marks.rs` | Screen geometry, and screenshots with elements outlined |
| `location.rs` | Setting the location the phone reports |
| `mcp/`, `http.rs` | The MCP tools and the HTTP server |
| `viewer/`, `video/` | The browser viewer and the screen video |

## Acknowledgments

The protocol work in [idevice](https://github.com/jkcoxson/idevice) makes this possible, and
[iphone-control](https://github.com/Derrors/iphone-control) documented how iOS 27's services behave.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project
by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
