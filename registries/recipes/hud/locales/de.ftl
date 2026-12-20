fret-ui-hud-hold-label = Zum Bestätigen gedrückt halten
fret-ui-hud-hold-confirm-again = Erneut bestätigen
fret-ui-hud-hold-confirmed = Bestätigt
fret-ui-hud-hold-announcement =
    { $count ->
        [one] { $label }. { $confirmed }
       *[other] { $label }. { $count }-mal { $confirmed }
    }
fret-ui-hud-keybind-interact = Interagieren
fret-ui-hud-keybind-clear = Löschen
fret-ui-hud-keybind-instruction = Taste oder Controllertaste drücken
fret-ui-hud-keybind-cancelled = Eingabeerfassung abgebrochen
fret-ui-hud-keybind-conflict = Tastenbelegung bereits vergeben
fret-ui-hud-keybind-clear-action = { $clear }: { $action }
fret-ui-hud-hotbar = Schnellzugriffsleiste
fret-ui-hud-hotbar-count =
    { $count ->
        [one] ein Gegenstand
       *[other] { $count } Gegenstände
    }
fret-ui-hud-hotbar-charges =
    { $count ->
        [one] { $count } von { $maximum } Ladung
       *[other] { $count } von { $maximum } Ladungen
    }
fret-ui-hud-cross-hotbar = Kreuzförmige Schnellzugriffsleiste
fret-ui-hud-cross-left = Links
fret-ui-hud-cross-right = Rechts
fret-ui-hud-slot-cooldown = Abklingzeit
fret-ui-hud-cross-empty = Leer
fret-ui-hud-inventory-transfer = Inventar
fret-ui-hud-radial-label = Aktionsrad
fret-ui-hud-radial-cancel = Abbrechen
fret-ui-hud-radial-return = Zum Abbrechen zur Mitte zurückkehren
fret-ui-hud-radial-unavailable = Nicht verfügbar
fret-ui-hud-radial-reason = { $label }, { $reason }
fret-ui-hud-slot-resource-badge = Zu wenig
fret-ui-hud-slot-resource-shortage = Nicht genügend Ressourcen
fret-ui-hud-slot-disabled = Deaktiviert
fret-ui-hud-slot-queue-ready = Einreihen möglich
fret-ui-hud-slot-queued = In der Warteschlange
fret-ui-hud-chat-unread =
    { $count ->
        [one] { $count } neue Nachricht
       *[other] { $count } neue Nachrichten
    }
