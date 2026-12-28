# miphone

A softphone for Mitel MiCollab systems, written in Rust. It signs in to a MiCollab server
with the user's own account, downloads the SIP account the same way the MiCollab PC client
does, registers with the phone system and makes and receives audio calls.

This is an independent project. It is not affiliated with, endorsed by or supported by
Mitel. "Mitel" and "MiCollab" are trademarks of their owner. The program contains no code or
assets from the original client; it talks to the server over the same network protocols.

For Windows and Linux (x86_64). The user interface is in German on a German system and in
English on every other; it follows the display language of Windows, or `LC_ALL`,
`LC_MESSAGES` and `LANG` on Linux.

## Screenshots

The window on a German system, in the dark mode:

| Phone | Sign-in | Sign-in with a link |
|:---:|:---:|:---:|
| <img src="screenshots/phone.png" width="250" alt="The phone page with the dial pad, the own name and status at the top and the pages at the left"> | <img src="screenshots/sign-in.png" width="250" alt="The sign-in with server, user name and password"> | <img src="screenshots/sign-in-link.png" width="250" alt="The dialog that takes the link from the welcome mail"> |

## What it does

- **Sign-in like the original client**: server, user name and password; the SIP account
  comes from the server's deployment profile. Accounts with several extensions ask which one
  to use.
- **Office users and ACD agents**: the profile says which kind of account it is, and the
  softphone presents itself to the phone system accordingly.
- **Teleworker on or off**: registers through the border gateway (MBG) or directly at the
  phone system, as the profile says. If the profile leaves the choice to the user, it can be
  changed in the settings without signing in again.
- **Calls**: outgoing and incoming audio calls, hold and resume, blind transfer, mute, DTMF.
  Contact center agents can also consult somebody while the caller waits, swap between the two
  and connect them.
  Two bars show live how loud the other side and the own microphone are, with a mark at the
  loudest moment of the call.
- **Audio**: G.722 (wideband), G.711 A-law and µ-law, offered in this order; Opus (wideband) on request. Like the Mitel client, miphone takes the codecs the MiCollab profile prefers (`sip_use_basic_codecs`), unless they are chosen in the settings or with `sip.codecs`. Selectable microphone and speaker.
- **Hot desking**: follows the server's hot desk login and logout. If another client takes
  the phone over, a click on the own name offers to connect again; the same button
  disconnects the phone without closing miphone.
- **Clusters**: if the profile leaves it to DNS (SRV records) to name the telephone systems,
  miphone registers with the first one that works. It notices within about a minute and a half
  when that fails, goes to the next one, and returns once the better one is back, but never
  during a call.
- **Presence**: shows and sets the own status, shows the status of contacts. If the server takes
  the status from Microsoft Teams, it can only be changed there, and miphone says so.
  For users who cannot tell the colours apart, the colour-blind mode in the settings adds a sign
  to each status: a tick, a clock, a handset and so on.
- **Personal message**: a short text below the own name that colleagues see in their contact
  lists, changed with a click on it. Theirs are shown in the phone book.
- **Agent status of the contact center**: for ACD agents of a Mitel MiContact Center ("CX
  Ignite" in the browser), a button beside the own name shows the agent status and sets it:
  available, pause with one of the reasons the administrator set up, do not disturb and
  offline. Changes made elsewhere, e.g. in CX Ignite or by the server, show at once. The
  server and its own login (which need not be the MiCollab one) are entered in the settings;
  without them there is no button.
- **Calls from a queue**: who really calls is shown while it still rings, not the number of the
  announcement system that passes the call on, together with the name of the queue. MiCollab
  tells this; the login of the contact center is not needed.
- **Team**: with that login, a page of its own lists the agents of the user's agent groups,
  grouped by what they do (available, in a call, wrap-up, pause, do not disturb, signed off),
  with the reason, how long and their extension, updated as it changes.
- **Manage status**: sets for each status where calls go: to which phones, and where to
  when busy or not answered. Opened from the settings; kept on the server like in MiCollab.
- **My numbers**: shows the user's numbers on the server. Own ones can be added, changed,
  published to colleagues and deleted, and then be chosen as a destination in the statuses.
- **Phone book**: the corporate directory and the user's contact groups, with search and a
  filter for the contacts who are available, which a search leaves aside. Contacts are
  shown with their picture if the server has one.
  While a number is dialled, the contacts it fits are offered.
- **Ringtone**: two built-in tones or a sound file of your own, on one or several output
  devices, with its own volume.
- **Popup for calls**: a small window above all others, with the caller, their picture and
  buttons to answer and decline, in a corner of the main screen chosen in the settings. During
  a call, and for a call you make, it is there only while you work with another program,
  with buttons to mute and hang up, unless it is closed. The main window stays in the
  background; it comes to the front only if the popup is switched off. On Wayland the
  desktop decides where the popup appears.
- **Headset buttons**: answer, hang up and mute with the buttons of a USB headset, which
  shows ringing and the call in progress (standard USB HID telephony, no software of the
  maker needed). Off until switched on in the settings. Windows only so far.
- **Presence light**: shows ringing and calls on a Kuando Busylight, by telling the program
  that drives the light (RustyBusylight, over its named pipe; on Linux over the socket
  `$XDG_RUNTIME_DIR/RustyBusylight.sock`). Off until switched on in the settings; does
  nothing if that program does not run.
- **Noise suppression** for the microphone (RNNoise), to be switched off in the settings.
- **Compressor** for what the other side says: evens out quiet and loud callers and softens peaks; off by default, to be switched on in the settings (`[audio] compressor = true` for the command line version).
- **Ringback and busy tone** on outgoing calls, made by the program (425 Hz in the German
  rhythm) unless the other end sends sound of its own.
- **A short tone when a call is connected and when it ends**, as on mobile phones.
- **Updates**: the released program looks for a newer release on GitHub, asks, and then
  replaces itself and starts again. Those who run a pre-release are offered pre-releases
  too. To be switched off in the settings. A program in a folder it cannot write to does
  not update itself.
- **External address books**: any number of CardDAV address books, found by the search.
- **Own contacts**: contacts the user creates, stored encrypted on the computer only.
- **Call history**, kept locally.
- **Widget on the phone page**: a double click with the right mouse button on the free area
  below the dial pad chooses what it shows: nothing, the latest calls,
  a cat or a dog. A double click on a call takes its number into the number field; the cat and
  the dog like to be clicked, too. The dog barks while a call rings, to be seen only. The dial
  pad stays in its place, so a low window has little or no room for the widget; for the cat and
  the dog it may have to be a little higher than at the first start.
- **The window comes back where it was**, with its size. On Wayland only the size is kept,
  because the desktop places the windows there.
- **Local data is encrypted** with the Windows account (DPAPI) under `%APPDATA%\miphone`.
  On Linux it lies under `$XDG_DATA_HOME/miphone` (usually `~/.local/share/miphone`),
  encrypted with a key that is kept in the keyring of the desktop (KWallet, GNOME Keyring
  or another Secret Service). Without a keyring the key lies in a file beside the data,
  readable for the user only, and the settings say so. The password is stored only if
  "stay signed in" is ticked.

Not implemented: consultation calls for users who are not contact center agents, conference,
echo cancellation, video, chat, voicemail, SRTP, CloudLink and OIDC sign-in.

## Building

Requirements: a current Rust toolchain (edition 2024), on Windows with the MSVC target, and
CMake for the bundled Opus library. On Linux also a C compiler, `pkg-config` and the
development files of ALSA and OpenSSL:

```
sudo apt install build-essential cmake pkg-config libasound2-dev libssl-dev   # Debian, Ubuntu
sudo pacman -S --needed base-devel cmake pkgconf alsa-lib openssl             # Arch, CachyOS
```

```
cargo build --release
```

This produces two programs in `target/release` (on Windows with `.exe` at the end):

| Program | Purpose |
|---|---|
| `miphone-gui` | The softphone with its window. |
| `miphone` | A command line version for testing, configured through a file. |

Run the tests with `cargo test --workspace`. They need no server.

## Running on Linux

The released archive `miphone-<version>-linux-x64.zip` holds both programs; unpack it into a
folder of your own and start `miphone-gui`. It needs a desktop with Wayland or X11, OpenSSL 3
and a sound server that speaks the PulseAudio protocol (PipeWire with `pipewire-pulse`, or
PulseAudio), as the usual desktops have them.

## Using the window

Start `miphone-gui` and enter the MiCollab server, user name and password. After
sign-in the window has four pages: phone, contacts, history and settings. The settings open
with an overview that shows how things are set; a click on a line leads to its settings, the
arrow at the top, Esc or the back button of the mouse back.

Instead, "Sign in with a link" takes the link from the welcome mail of the MiCollab server
(`https://<server>/mdpapi/v1/edduriredirect?token=...`). Copy it from the mail without opening
it, because the server may accept it only once. The server then tells the account; the
password is asked for only if the server does not know it. Links of Mitel's redirect server
(`easydeploy.net`) are not supported.

Only one softphone can be registered for an extension at a time. Switch the softphone of
the original client off before using this one.

`miphone-gui --profile:<name>` uses a profile: settings, contacts and history are then
kept in `%APPDATA%\miphone.<name>` instead of `%APPDATA%\miphone` (on Linux in
`miphone.<name>` beside `miphone`), so several accounts can be used side by side. The name may contain letters, digits, `-` and `_`.

`miphone-gui --graphics:<name>` draws the windows through the graphics interface of that
name: `dx12` (DirectX 12, Windows only), `vulkan` or `gl` (OpenGL). Without it the program
chooses for itself, which is Vulkan on most computers with a graphics card. It also does so
when the name is unknown or the computer has nothing for it. The settings show under
"General", at the very bottom, which one is in use.

External address books are added in the settings under "Contacts": "Manage address books"
opens a window of its own with a table of them. So far these are CardDAV servers, with or
without a login (HTTPS only; the password is stored encrypted like everything else). The
domain of the server is enough as the address: `https://` and `/.well-known/carddav` are
added when it is saved. Each book is downloaded at every start and kept encrypted for the
next one. Their contacts are not listed; a search in the company contacts finds them, and
they give callers their names.

`miphone-gui --demo` opens the window with sample data and without any network
connection, which is useful when working on the layout. Variants: `--demo=dial`, `recent`, `cat`, `dog`, `bark`, `call`, `dialing`,
`incoming`, `history`, `settings`, `ringing`, `audio`, `connection`, `general`, `status`, `agent`, `team`, `cx`, `message`, `teams`, `offline`, `managestatus`, `editstatus`, `mynumbers`, `editnumber`, `update`, `contacts`, `available`, `numbers`, `own`, `newcontact`, `savenumber`, `books`, `newbook`, `missed`, `closing`,
`login`, `link`, `reset`. With `--theme=light` or `--theme=dark` it shows that mode, whatever the system uses; `--demo=incoming --popup=top-left` (`top-right`, `bottom-left`, `bottom-right`, `off`) shows the popup of a call in that corner, `--demo=call` the one during a call and `--demo=dialing` the one of a call you make, both once another program has the focus. `--signs=on` shows the statuses in the colour-blind mode.

## Using the command line version

Copy `config.example.toml` to `config.toml` and fill it in; the comments in the file explain
every option. `config.toml` is ignored by git.

```
miphone --config config.toml              # sign in, register, then type commands
miphone --config config.toml --provision-only   # only fetch and show the SIP account
miphone --verbose                         # also print the SIP messages (without credentials)
```

The MiCollab password is asked for at start, or read from `MIPHONE_MICOLLAB_PASSWORD`. A SIP
account can also be entered by hand in the `[sip]` section, without a MiCollab server.

## Layout

| Path | Contents |
|---|---|
| `crates/misip` | SIP messages, digest authentication, SDP, RTP, G.711, G.722. No I/O. |
| `crates/miphone` | Provisioning, the SIP user agent, audio, the MiCollab server API, the event channel, the agent status of the contact center, encrypted storage, and the command line program. |
| `crates/miphone-gui` | The window, built with egui. |

## Relation to the original client

This program contains neither keys nor other secrets of the original client and does not
need them. It does not read the original client's stored settings.

## License

MIT, see `LICENSE`.

## Third-party material

The window uses the typefaces Inter and JetBrains Mono, licensed under the SIL Open Font
License 1.1 (see `Inter-OFL.txt` and `JetBrainsMono-OFL.txt` in
`crates/miphone-gui/assets/fonts`).

The handset in the program's icon is "call" from the Material Icons by Google, licensed
under the Apache License 2.0.
