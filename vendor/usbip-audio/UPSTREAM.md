usbip-audio 0.1.0
Upstream: https://github.com/network-audio/usbip-audio
Commit: 58032ab0664ffec1d0c178f40a3a69359c21f597
License: MIT (LICENSE)
Local changes:
- CREATE_NO_WINDOW, captured command errors, and a 15-second child process timeout on usbip.exe helper commands.
- Optional UAC2 Feature Units from -96 to 0 dB: master volume on playback and individual channel volumes on capture. Soon Link Pro enables both and describes both routed terminals as line connectors. Gains preserve the 24-bit format and never amplify the USB samples.
- Exclusive import leases and disconnect status for reconnect, cancellable attach and bounded detach deadlines, and per-worker PCM scratch reuse.
Other source differences from this commit are rustfmt formatting only.
