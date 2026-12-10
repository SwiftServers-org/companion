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
