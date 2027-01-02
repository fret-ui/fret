fret-ui-game-empty = Empty
fret-ui-game-interact = Interact
fret-ui-game-inventory = Inventory
fret-ui-game-inventory-quantity =
    { $count ->
        [one] one item
       *[other] { $count } items
    }
fret-ui-game-rarity-common = Common
fret-ui-game-rarity-uncommon = Uncommon
fret-ui-game-rarity-rare = Rare
fret-ui-game-rarity-epic = Epic
fret-ui-game-rarity-legendary = Legendary
fret-ui-game-slot-resource-badge = OOM
fret-ui-game-slot-resource-shortage = Insufficient resource
fret-ui-game-slot-disabled = Disabled
fret-ui-game-slot-cooldown = Cooldown
fret-ui-game-slot-queue-ready = Queue ready
fret-ui-game-slot-queued = Queued
fret-ui-game-stat-comparison = Equipment comparison
fret-ui-game-stat-equipped = Equipped
fret-ui-game-stat-candidate = New
fret-ui-game-stat-delta = Change
fret-ui-game-stat-better = Better
fret-ui-game-stat-worse = Worse
fret-ui-game-stat-unchanged = Unchanged
fret-ui-game-stat-result = { $meaning }, { $change }
fret-ui-game-vital-health = Health
fret-ui-game-vital-mana = Mana
fret-ui-game-vital-stamina = Stamina
fret-ui-game-vital-shield = Shield
fret-ui-game-vital-critical = Critical
fret-ui-game-aura-stack = stack
fret-ui-game-aura-stacks = stacks
fret-ui-game-aura-seconds = seconds remaining
fret-ui-game-aura-short-seconds = s
fret-ui-game-active-effects = Active effects
fret-ui-game-buff = Buff
fret-ui-game-debuff = Debuff
fret-ui-game-expiring = Expiring
fret-ui-game-expired = Expired
fret-ui-game-casting = Casting
fret-ui-game-interruptible = Interruptible
fret-ui-game-shielded = Shielded
fret-ui-game-interrupted = Interrupted
fret-ui-game-cast-failed = Failed
fret-ui-game-cast-completed = Completed
fret-ui-game-death-recap = Death recap
fret-ui-game-eliminated-by = Eliminated by
fret-ui-game-lethal-source = Lethal source
fret-ui-game-safe-area = HUD safe area
fret-ui-game-objective = Objective
fret-ui-game-objective-progress = In progress
fret-ui-game-objective-urgent = Urgent
fret-ui-game-objective-complete = Complete
fret-ui-game-party = Party
fret-ui-game-party-leader = Leader
fret-ui-game-party-downed = Downed
fret-ui-game-paused = Paused
fret-ui-game-frame-telemetry = Frame telemetry
fret-ui-game-fps = FPS
fret-ui-game-frame-time = Frame (ms)
fret-ui-game-draw-calls = Draw calls
fret-ui-game-memory = Mem (MiB)
fret-ui-game-controls = Controls
fret-ui-game-scoreboard = Scoreboard
fret-ui-game-scoreboard-you = You
fret-ui-game-scoreboard-rank = Rank
fret-ui-game-scoreboard-callsign = Callsign
fret-ui-game-scoreboard-kda = K / D / A
fret-ui-game-scoreboard-ping = Ping (ms)
fret-ui-game-subtitles = Subtitles
fret-ui-game-notifications = Notifications
fret-ui-game-achievement = Achievement
fret-ui-game-loot = Loot
fret-ui-game-system = System
fret-ui-game-loading = Loading
fret-ui-game-turn-order = Turn order
fret-ui-game-turn-now = Now
fret-ui-game-ally = Ally
fret-ui-game-enemy = Enemy
fret-ui-game-neutral = Neutral
fret-ui-game-squad = Squad
fret-ui-game-prompt-tap = Tap
fret-ui-game-prompt-left = Left
fret-ui-game-prompt-right = Right
fret-ui-game-prompt-north = North
fret-ui-game-prompt-south = South
fret-ui-game-prompt-east = East
fret-ui-game-prompt-west = West
fret-ui-game-stat-name = Stat
fret-ui-game-offscreen = Offscreen, { $caption }
fret-ui-game-boss-health = Boss health
fret-ui-game-boss-stagger = Stagger
fret-ui-game-boss-phases =
    { $count ->
        [one] 1 phase remaining
       *[other] { $count } phases remaining
    }
fret-ui-game-boss-combo = Combo damage
fret-ui-game-skill-bar = Skill bar
fret-ui-game-skill-count =
    { $count ->
        [one] one item
       *[other] { $count } items
    }
fret-ui-game-skill-charges =
    { $count ->
        [one] { $count } of { $maximum } charge
       *[other] { $count } of { $maximum } charges
    }
fret-ui-game-quests = Quests
fret-ui-game-quest-track = Track
fret-ui-game-quest-untrack = Untrack
fret-ui-game-quest-complete = Complete
fret-ui-game-quest-prompt = <kbd data-l10n-name="prompt">[{ $fallback }]</kbd> { $action }
fret-ui-game-quest-hold-prompt = Hold <kbd data-l10n-name="prompt">[{ $fallback }]</kbd> to { $action }
fret-ui-game-objective-prompt = Press <kbd data-l10n-name="prompt">[{ $fallback }]</kbd> — { $action }
fret-ui-game-compass = Compass
fret-ui-game-compass-above = Above
fret-ui-game-compass-below = Below
fret-ui-game-radial-label = Action wheel
fret-ui-game-radial-cancel = Cancel
fret-ui-game-radial-return = Center to cancel
fret-ui-game-radial-unavailable = Unavailable
fret-ui-game-radial-reason = { $label }, { $reason }
fret-ui-game-dialogue = Dialogue
fret-ui-game-dialogue-continue = Continue
fret-ui-game-dialogue-skip = Skip
fret-ui-game-dialogue-cancel = Cancel
fret-ui-game-dialogue-prompt = Press <kbd data-l10n-name="prompt">[{ $fallback }]</kbd> to { $action }
fret-ui-game-kill-feed = Elimination feed
fret-ui-game-kill-headshot = Headshot
fret-ui-game-kill-critical = Critical
fret-ui-game-kill-assist = Assist
fret-ui-game-kill-environmental = Environmental
fret-ui-game-kill-eliminated = { $actor } eliminated { $target }
fret-ui-game-loot-pickup = Item acquired
fret-ui-game-loot-power = Power { $power }
fret-ui-game-loot-level = Lv { $level }
fret-ui-game-compare-title = Item comparison
fret-ui-game-compare-equipped = Equipped
fret-ui-game-compare-candidate = Candidate
fret-ui-game-compare-equip = Equip
fret-ui-game-compare-dismantle = Dismantle
fret-ui-game-compare-toggle = Compare
fret-ui-game-glossary-locked = Locked
fret-ui-game-glossary-depth = L{ $depth }
