fret-ui-hud-hold-label = Hold to Confirm
fret-ui-hud-hold-confirm-again = Confirm again
fret-ui-hud-hold-confirmed = Confirmed
fret-ui-hud-hold-announcement =
    { $count ->
        [one] { $label }. { $confirmed }
       *[other] { $label }. { $confirmed } { $count } times
    }
fret-ui-hud-keybind-interact = Interact
fret-ui-hud-keybind-clear = Clear
fret-ui-hud-keybind-instruction = Press a key or button
fret-ui-hud-keybind-cancelled = Capture cancelled
fret-ui-hud-keybind-conflict = Binding already in use
fret-ui-hud-keybind-clear-action = { $clear } { $action }
fret-ui-hud-hotbar = Hotbar
fret-ui-hud-hotbar-count =
    { $count ->
        [one] one item
       *[other] { $count } items
    }
fret-ui-hud-hotbar-charges =
    { $count ->
        [one] { $count } of { $maximum } charge
       *[other] { $count } of { $maximum } charges
    }
fret-ui-hud-cross-hotbar = Cross hotbar
fret-ui-hud-cross-left = Left
fret-ui-hud-cross-right = Right
fret-ui-hud-slot-cooldown = Cooldown
fret-ui-hud-cross-empty = Empty
fret-ui-hud-inventory-transfer = Inventory
fret-ui-hud-radial-label = Action wheel
fret-ui-hud-radial-cancel = Cancel
fret-ui-hud-radial-return = Center to cancel
fret-ui-hud-radial-unavailable = Unavailable
fret-ui-hud-radial-reason = { $label }, { $reason }
fret-ui-hud-slot-resource-badge = OOM
fret-ui-hud-slot-resource-shortage = Insufficient resource
fret-ui-hud-slot-disabled = Disabled
fret-ui-hud-slot-queue-ready = Queue ready
fret-ui-hud-slot-queued = Queued
fret-ui-hud-chat-unread =
    { $count ->
        [one] { $count } new message
       *[other] { $count } new messages
    }
