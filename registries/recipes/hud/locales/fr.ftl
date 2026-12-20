fret-ui-hud-hold-label = Maintenir pour confirmer
fret-ui-hud-hold-confirm-again = Confirmer à nouveau
fret-ui-hud-hold-confirmed = Confirmé
fret-ui-hud-hold-announcement =
    { $count ->
        [one] { $label }. { $confirmed }
       *[other] { $label }. { $confirmed } { $count } fois
    }
fret-ui-hud-keybind-interact = Interagir
fret-ui-hud-keybind-clear = Effacer
fret-ui-hud-keybind-instruction = Appuyez sur une touche ou un bouton
fret-ui-hud-keybind-cancelled = Capture annulée
fret-ui-hud-keybind-conflict = Raccourci déjà utilisé
fret-ui-hud-keybind-clear-action = { $clear } le raccourci de { $action }
fret-ui-hud-hotbar = Barre de raccourcis
fret-ui-hud-hotbar-count =
    { $count ->
        [0] 0 objets
        [one] un objet
       *[other] { $count } objets
    }
fret-ui-hud-hotbar-charges =
    { $count ->
        [0] 0 charges sur { $maximum }
        [one] { $count } charge sur { $maximum }
       *[other] { $count } charges sur { $maximum }
    }
fret-ui-hud-cross-hotbar = Barre de raccourcis en croix
fret-ui-hud-cross-left = Gauche
fret-ui-hud-cross-right = Droite
fret-ui-hud-slot-cooldown = Recharge
fret-ui-hud-cross-empty = Vide
fret-ui-hud-inventory-transfer = Inventaire
fret-ui-hud-radial-label = Roue d’actions
fret-ui-hud-radial-cancel = Annuler
fret-ui-hud-radial-return = Revenir au centre pour annuler
fret-ui-hud-radial-unavailable = Indisponible
fret-ui-hud-radial-reason = { $label }, { $reason }
fret-ui-hud-slot-resource-badge = Insuffisant
fret-ui-hud-slot-resource-shortage = Ressource insuffisante
fret-ui-hud-slot-disabled = Désactivé
fret-ui-hud-slot-queue-ready = Prêt à mettre en file
fret-ui-hud-slot-queued = En file d’attente
fret-ui-hud-chat-unread =
    { $count ->
        [one] { $count } nouveau message
       *[other] { $count } nouveaux messages
    }
