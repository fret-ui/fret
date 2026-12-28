# fret-platform-linux

Portable session and UTF-8 surrounding-text validation for the Fret Linux host.
The host passes winit events to the adapter and sends negotiated updates through
winit's existing Wayland or XIM connection. XIM has no surrounding-text support.
No native seat identity, compositor serial or transaction boundary is inferred.
