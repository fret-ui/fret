# fret-platform-windows

`WindowsIme` owns the IMM32 connection for one HWND on its UI thread. It queues
stamped composition events for `fret-host` and positions the composition and
candidate windows in physical client pixels. Native callbacks never borrow the
editor. The host drains completion results before a focus transfer and cancels
remaining input when disabling the connection.
