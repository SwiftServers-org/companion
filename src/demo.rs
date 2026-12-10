//! Sample data for working on the UI without a panel. Only built with `--features demo`.

pub fn wanted() -> bool {
    std::env::var("SWIFT_DEMO").is_ok_and(|screen| screen != "signin")
}

pub fn screen() -> String {
    std::env::var("SWIFT_DEMO").unwrap_or_default()
}

pub const SCRIPT: &str = r#"# Welcome kit for new players
options:
	prefix: &8[&bSwift&8]
	kit-cooldown: 1 day

on first join:
	broadcast "{@prefix} &7Say hi to &b%player%&7, they're new here!"
	give player 1 stone sword named "&bStarter Sword"
	set {_spawn} to location of spawn of world "world"
	teleport player to {_spawn}

command /kit [<text>]:
	permission: kit.use
	cooldown: {@kit-cooldown}
	trigger:
		if arg-1 is not set:
			send "{@prefix} &7Kits: &bstarter&7, &bbuilder"
			stop
		if arg-1 is "starter":
			give player 16 bread
			give player 1 iron pickaxe
			send "{@prefix} &aEnjoy your kit!"
		else if arg-1 is "builder":
			give player 64 oak planks
			give player 32 glass

every 30 minutes:
	loop all players:
		if loop-player has permission "swift.vip":
			add 10 to {credits::%loop-player's uuid%}
			send action bar "&b+10 credits" to loop-player
"#;

/// Skript's console answer to reloading the demo script with mistakes in it.
pub const RELOAD: &str = "[18:02:11 INFO]: [Skript] Reloading kits.sk...
[18:02:11 INFO]: \x1b[1m\x1b[38;2;255;85;85mLine 20:\x1b[0m\x1b[38;2;170;170;170m (kits.sk)\x1b[0m
[18:02:11 INFO]: \x1b[38;2;255;85;85m    Can't understand this condition/effect: give player 16 bred\x1b[0m
[18:02:11 INFO]: \x1b[38;2;255;170;0m    Line: \x1b[38;2;170;170;170mgive player 16 bred\x1b[0m
[18:02:11 INFO]:  
[18:02:11 INFO]: \x1b[1m\x1b[38;2;255;170;0mLine 30:\x1b[0m\x1b[38;2;170;170;170m (kits.sk)\x1b[0m
[18:02:11 INFO]: \x1b[38;2;255;255;85m    List is missing 'and' or 'or', defaulting to 'and': 10, {credits}\x1b[0m
[18:02:11 INFO]: \x1b[38;2;255;170;0m    Line: \x1b[38;2;170;170;170madd 10 to {credits::%loop-player's uuid%}\x1b[0m
[18:02:11 INFO]:  
[18:02:11 INFO]: [Skript] Encountered 1 error while reloading kits.sk! (6ms)
";

/// A few minutes of a Paper server's console.
pub const CONSOLE: &str = "[17:58:02 INFO]: Starting minecraft server version 26.3
[17:58:02 INFO]: Loading properties
[17:58:03 INFO]: \x1b[38;2;255;170;0m[Skript]\x1b[0m Loaded 3 scripts with a total of 9 structures in 0.31 seconds
[17:58:04 INFO]: Done (4.812s)! For help, type \"help\"
[18:01:40 INFO]: MossyPickaxe joined the game
[18:01:52 INFO]: <MossyPickaxe> anyone up for the new kit?
[18:02:05 WARN]: \x1b[38;2;255;255;85mCan't keep up! Is the server overloaded? Running 2104ms or 42 ticks behind\x1b[0m
[18:02:11 INFO]: [Skript] Reloading kits.sk...
[18:02:11 INFO]: \x1b[38;2;85;255;85mSuccessfully reloaded kits.sk. (4ms)\x1b[0m
[18:02:30 INFO]: Kestrel_Dev issued server command: /kit starter
";
