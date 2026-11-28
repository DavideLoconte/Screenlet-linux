<p align="center"><img src="docs/icon.png" width="128" alt="Screenlet icon"></p>

<h1 align="center">Screenlet for GNOME</h1>

<p align="center">An Android tablet as a second screen for GNOME on Wayland,<br>
with touch and pen, over USB-C or Wi-Fi.</p>

---

This is the Linux side of Screenlet. The tablet runs [Screenlet Companion](https://github.com/DavideLoconte/Screenlet-companion); [Screenlet for macOS](https://github.com/DavideLoconte/Screenlet-macos) and [Screenlet for Windows](https://github.com/DavideLoconte/Screenlet-windows) do the same on the other systems, and all of them speak the [Screenlet protocol](PROTOCOL.md).

It is written in Rust with GTK 4, libadwaita and GStreamer. The virtual monitor comes from Mutter's private D-Bus interfaces, which, unlike the screen-sharing portal, do not ask the user for consent every time.

> [!NOTE]
> Screenlet is in development and may still change.

## Usage

1. Install the package on the computer and [Screenlet Companion](https://github.com/DavideLoconte/Screenlet-companion) on the tablet.
2. Plug the tablet in, or put both on the same Wi-Fi, and press **Connect** in the Screenlet window. The first time, check that both screens show the same six-digit code. With several tablets on the cable, each gets its own row; one shows the desktop at a time.
3. Stop the session from the same window. Closing the window leaves Screenlet running in the background. A setting starts the session by itself when a paired tablet is plugged in.

The settings are the same as on macOS and Windows: Extend or Mirror (and which monitor), resolution, Optimize for (Lowest latency, Balanced, Sharpest) and the connection (Automatic, Wi-Fi, Cable). Under Advanced you can set the refresh rate, codec, bitrate, largest frame, packet size and keyframe interval, and the Statistics group shows the latency stage by stage.

Touches reach GNOME as Wayland touch events straight away, so the system gestures work. The S Pen is a pen tablet with pressure, tilt and hover, mapped onto the tablet's monitor. A small root helper makes that tablet: D-Bus starts it on demand, and polkit lets the session in front of the computer use it without a password. Without the helper, the pen moves the pointer.

When there is no network in common, a paired tablet can host its own Wi-Fi Direct group, and Screenlet joins it through NetworkManager.

## Installation

The [Releases](../../releases) page has an `.rpm` for Fedora and a `.deb` for Ubuntu 24.04 and later. Either installs:
- `screenlet`, the app;
- `screenlet-pen-helper`, with its D-Bus and polkit files;
- a udev rule that lets the user's session open the tablet on USB.

### From source

The libraries it builds against are listed in the `Containerfile`. With them installed:

```bash
cargo build --release && sudo tools/package.sh install
```

### Requirements

- GNOME 46 or later, on Wayland.
- A hardware video encoder. Screenlet tries, in this order:
  1. Intel VA-API low-power H.264 (`vah264lpenc`, in `gstreamer1-plugins-bad`);
  2. NVIDIA NVENC (`nvh264enc`);
  3. Intel Quick Sync (`qsvh264enc`);
  4. Intel VA-API (`vah264enc`).

Without one, it encodes on the CPU with `x264enc` or `openh264enc`. It uses HEVC when both the computer and the tablet have hardware for it.

## Latency

Mutter's PipeWire stream delivers frames at the tablet's refresh rate, and the queue behind it holds one frame: an older one is dropped. Colour conversion and scaling run on the GPU (VA-API post-processing on Intel, CUDA on NVIDIA). The encoders are set for speed: NVENC preset P1 with ultra-low-latency tuning, VA-API's fastest target usage, no B-frames and one reference frame.

Each packet is sealed with AES-GCM into a buffer allocated once (about 0.5 µs a packet), and a whole frame leaves in one `sendmmsg` call, or in bulk USB transfers on the cable. While more than 60 ms of the bitrate is waiting to leave, new frames are not encoded, and the bitrate follows the latency the tablet reports.

### Benchmarks

On an Intel UHD Graphics 630 and NVIDIA GeForce GTX 1660 Ti, GNOME 50, at 1920×1200 and 60 Hz, before the network:

| Encoder | Conversion | Encoding | Total |
|---|---|---|---|
| NVENC H.264 (CUDA conversion) | 3.5 ms | 2.9 ms | 6.5 ms |
| NVENC HEVC (CUDA conversion) | 3.6 ms | 2.6 ms | 6.2 ms |
| NVENC H.264 (CPU conversion) | 2.9 ms | 3.8 ms | 6.9 ms |
| x264 (software) | 3.7 ms | 3.0 ms | 6.7 ms |

```bash
screenlet --bench 10 [mirror]           # this computer's part alone (mirror: capturing through Mutter)
screenlet --show-cable 20 [options]     # on the tablet on the cable, the latency logged every 2 s
screenlet --show-wifi 20 [options]      # over Wi-Fi (options: mirror, h264, hevc, latency, clarity, 60, 120, small, large, pattern)
SCREENLET_ENCODER=nvh265enc SCREENLET_ENCODER_PROPS="preset=p2" screenlet --bench 10
```

## Development

```bash
tools/dev.sh cargo test        # in a Fedora container (podman, or DOCKER=docker)
tools/dev.sh tools/package.sh rpm
```

The tests cover the shared protocol vectors (`vectors.json`), the cable's framing, the bitrate control, touch and pen input, and the cost of sealing a packet. CI builds the RPM on Fedora and the DEB on Ubuntu, and a `v*` tag publishes them as a release.

The code is split by what it deals with:

| Directory | |
|---|---|
| `src/net/` | the TLS link and pairing, the USB cable, mDNS |
| `src/session/` | a display session: what to send, the sending and feedback threads, the bitrate |
| `src/capture/` | Mutter's screen cast and monitors, the GStreamer pipeline, display sizes |
| `src/input/` | touches and the pen, and the `/dev/uhid` pen tablet |
| `src/config/` | the identity, the paired tablets and the settings in `~/.config/screenlet` |
| `src/ui/` | the window and the D-Bus interface for the Quick Settings toggle |
| `src/bin/` | the pen helper |

## Still to check

- One tablet: its name in the window, Connect and Disconnect, starting by itself when plugged in.
- `screenlet --tablets` lists tablets by product name and serial without extra udev permissions.
- Two tablets: a row each, connecting the chosen one from the window, and `--show-cable 20 serial=SERIAL` from the command line.
- Two tablets: connecting the second ends the first session cleanly.
- Two tablets of the same model tell apart by the end of their serial.
- MediaTek tablets (such as the Bigme HiBreak Pro): `70-screenlet.rules`, the cable's framing and the decoder's buffers.
- How far the bitrate drops on full-screen motion, on different decoders.

## License

[MIT](LICENSE). Screenlet started as a fork of [Plus One](https://github.com/GabrieleSantangelo/PlusOne) by Gabriele Santangelo.

## AI disclosure

Much of this code was written with Anthropic's Claude, through Claude Code, under the author's design, specification and testing on real hardware.
