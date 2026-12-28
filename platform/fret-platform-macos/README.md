# fret-platform-macos

AppKit text input for the Fret host. Attach to a live winit AppKit view on the
main thread after AccessKit, with winit IME disabled. Drop before AccessKit.
Each view owns a UTF-16 shadow and a queue of stamped edits. Drain edits on the
host thread and retire the session on rejection or focus loss. The portable
store has no AppKit, window, or editor dependency.
