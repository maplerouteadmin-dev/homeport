//! The games Homeport supports and the versions of each it can prepare: the
//! one table both Homeport (the list, Prepare game) and `swrc extract` (the
//! first long step of Prepare) read. A game or version not in it isn't
//! prepared: the recompiled code and its fixes are made for one build of a
//! game's code, and another build stops a moment after it starts.
//!
//! Games prepared before stay playable: only preparing is checked.
//! Developers: SWRC_ALLOW_UNSUPPORTED=1 skips the check.

/// The games Homeport supports (title id, name): always in the list, grey
/// until they're set up here.
pub const SUPPORTED: &[(&str, &str)] = &[
    ("01008db008c2c000", "Pokémon Shield"),
    ("01006f8002326000", "Animal Crossing: New Horizons"),
    ("01006bb00c6f0000", "The Legend of Zelda: Link's Awakening"),
    ("0100000000010000", "Super Mario Odyssey"),
    ("01006a800016e000", "Super Smash Bros. Ultimate"),
    ("0100abf008968000", "Pokémon Sword"),
    ("0100a3d008c5c000", "Pokémon Scarlet"),
    ("01008f6008c5e000", "Pokémon Violet"),
    ("01004d300c5ae000", "Kirby and the Forgotten Land"),
    ("010028600ebda000", "Super Mario 3D World + Bowser's Fury"),
    ("01008cf01baac000", "The Legend of Zelda: Echoes of Wisdom"),
    ("0100bde00862a000", "Mario Tennis Aces"),
    ("0100c9c00e25c000", "Mario Golf: Super Rush"),
    ("01007ef00011e000", "The Legend of Zelda: Breath of the Wild"),
    ("010093801237c000", "Metroid Dread"),
    ("010069401adb8000", "Unicorn Overlord"),
    ("01001f5010dfa000", "Pokémon Legends: Arceus"),
    ("0100c3601518c000", "Sid Meier's Civilization VII"),
    ("0100606026f12000", "Final Fantasy Resonance"),
    ("0100dca0064a6000", "Luigi's Mansion 3"),
    ("010055d009f78000", "Fire Emblem: Three Houses"),
    ("0100a3900c3e2000", "Paper Mario: The Origami King"),
    ("0100ecd018ebe000", "Paper Mario: The Thousand-Year Door"),
    ("0100eb500d92e000", "Groove Coaster: Wai Wai Party!!!!"),
    ("01003f80212d8000", "Groove Coaster Future Performers"),
    ("01002da013484000", "The Legend of Zelda: Skyward Sword HD"),
    ("0100152000022000", "Mario Kart 8 Deluxe"),
    ("010090c022978000", "Kingdom Hearts HD 1.5+2.5 ReMIX"),
    ("010076f0049a2000", "Bayonetta"),
    ("0100f43008c44000", "Pokémon Legends: Z-A"),
    ("010025b0100d0000", "Sports Story"),
    ("010068f00aa78000", "Final Fantasy XV Pocket Edition HD"),
    ("010018e011d92000", "Pokémon Shining Pearl"),
    ("0100000011d90000", "Pokémon Brilliant Diamond"),
    ("01003d200baa2000", "Pokémon Mystery Dungeon: Rescue Team DX"),
    ("01007960049a0000", "Bayonetta 2"),
    ("01006d0017f7a000", "Mario & Luigi: Brothership"),
    ("010015100b514000", "Super Mario Bros. Wonder"),
    ("0100bc0018138000", "Super Mario RPG"),
    ("010019401051c000", "Mario Strikers: Battle League"),
    ("01004a4010fea000", "Bayonetta 3"),
    ("010003f003a34000", "Pokémon: Let's Go, Pikachu!"),
    ("0100187003a36000", "Pokémon: Let's Go, Eevee!"),
    ("010051f0207b2000", "Tomodachi Life: Living the Dream"),
    ("0100554023408000", "Pokémon FireRed (English)"),
    ("01004b3023412000", "Pokémon FireRed (French)"),
    ("01007f8023416000", "Pokémon FireRed (German)"),
    ("010092302342a000", "Pokémon FireRed (Italian)"),
    ("01006fa0233f8000", "Pokémon FireRed (Japanese)"),
    ("0100eb702342c000", "Pokémon FireRed (Spanish)"),
    ("010034d02340e000", "Pokémon LeafGreen (English)"),
    ("010087c02342e000", "Pokémon LeafGreen (French)"),
    ("0100fd6023430000", "Pokémon LeafGreen (German)"),
    ("01005c7023432000", "Pokémon LeafGreen (Italian)"),
    ("0100f1e0233fa000", "Pokémon LeafGreen (Japanese)"),
    ("01002b5023434000", "Pokémon LeafGreen (Spanish)"),
    ("0100a9400c9c2000", "Tokyo Mirage Sessions #FE Encore"),
    ("010099c022b96000", "Super Mario Galaxy"),
    ("0100fd8022daa000", "Super Mario Galaxy 2"),
    ("010074f013262000", "Xenoblade Chronicles 3"),
    ("0100e95004038000", "Xenoblade Chronicles 2"),
    ("010015e00a1f8000", "Golf Story"),
    ("01006b601380e000", "Kirby's Return to Dream Land Deluxe"),
    ("0100f2c0115b6000", "The Legend of Zelda: Tears of the Kingdom"),
    ("01007330027ee000", "Ultra Street Fighter II: The Final Challengers"),
    ("01009b90006dc000", "Super Mario Maker 2"),
    ("0100c2500fc20000", "Splatoon 3"),
    ("010049900f546000", "Super Mario 3D All-Stars"),
    ("0100b7c00933a000", "Pikmin 4"),
    ("010081b01777c000", "Theatrhythm Final Bar Line"),
    ("0100d9f01d474000", "Rhythm Heaven Groove"),
    ("01000f1021fb0000", "Dragon Quest Monsters: The Withered World"),
    ("0100a250097f0000", "Dragon Ball FighterZ"),
    ("0100c9c022fc2000", "Fast & Furious: Arcade Edition"),
    ("0100a6301214e000", "Fire Emblem Engage"),
    ("0100c1f0051b6000", "Donkey Kong Country: Tropical Freeze"),
    ("0100770008dd8000", "Monster Hunter Generations Ultimate"),
    ("010012101468c000", "Metroid Prime Remastered"),
    ("010021a0197ba000", "Picross S9"),
    ("01002ce017d26000", "Picross S8"),
    ("01009b2016104000", "Picross S7"),
    ("010025901432a000", "Picross S6"),
    ("0100ac30133ec000", "Picross S5"),
    ("0100c250115dc000", "Picross S4"),
    ("010079200d330000", "Picross S3"),
    ("0100c9600a88e000", "Picross S2"),
    ("0100ba0003eea000", "Picross S"),
    ("010015101def8000", "Picross S NAMCO legendary edition"),
    ("0100d730260e4000", "Picross S KONAMI ANTIQUES edition"),
    ("01002b901fa74000", "Picross S Doraemon & F Characters Edition"),
    ("01006e8027dae000", "Picross S CLIMAX"),
    ("010061501e5c4000", "Picross -LogiartGrimoire-"),
    ("01009ad023f90000", "Picross S CAPCOM CLASSICS edition"),
    ("0100122023706000", "Picross S SNK CLASSICS & NEOGEO edition"),
    ("01004b100bda2000", "Kemono Friends Picross"),
    ("010012100e8dc000", "Picross Lord of the Nazarick"),
    ("0100f08018840000", "Picross X: Picbits vs Uzboross"),
    ("01003d2020aba000", "Picross: Juufuutei Raden's Guide for Pixel Museum"),
    ("01004c602018a000", "PICROSS Records of The Shield Hero"),
    ("010089701567a000", "Picross S GENESIS & Master System edition"),
];

/// Pokémon FireRed and LeafGreen (2026): each version and language is a title
/// of its own, sold and dumped on its own. One program (Nintendo's Game Boy
/// Advance emulator) built twelve times: the same code at the same
/// addresses, but for where its text sits. FireRed first, then LeafGreen.
pub const FIRERED_LEAFGREEN: &[&str] = &[
    "0100554023408000", // FireRed: English, French, German, Italian, Japanese, Spanish
    "01004b3023412000",
    "01007f8023416000",
    "010092302342a000",
    "01006fa0233f8000",
    "0100eb702342c000",
    "010034d02340e000", // LeafGreen, likewise
    "010087c02342e000",
    "0100fd6023430000",
    "01005c7023432000",
    "0100f1e0233fa000",
    "01002b5023434000",
];

/// Whether a game (title id) is one Homeport supports.
pub fn is_supported(title_id: u64) -> bool {
    let t = format!("{title_id:016x}");
    SUPPORTED.iter().any(|(id, _)| *id == t)
}

/// A supported game's name, as SUPPORTED spells it.
pub fn name(title_id: u64) -> Option<&'static str> {
    let t = format!("{title_id:016x}");
    SUPPORTED
        .iter()
        .find(|(id, _)| *id == t)
        .map(|(_, n)| *n)
        .or_else(|| unreleased(title_id).filter(|_| unreleased_allowed()).map(|(n, _)| *n))
}

/// What has been tested for a game, and so what Homeport prepares: the base
/// game on its own (`base`), the update (its version number and the version
/// players see), other updates that also work (`also`), and DLC played with
/// it. The update with every DLC listed here, together, is a tested setup;
/// so is the base game on its own where `base` says so. DLC is never
/// required to prepare.
pub struct Tested {
    pub title_id: u64,
    pub base: bool,
    pub update: Option<(u32, &'static str)>,
    /// More updates Homeport prepares (version number, the version players
    /// see), not the tested setup.
    pub also: &'static [(u32, &'static str)],
    pub dlc: &'static [(u64, &'static str)],
    /// The main module's build ID for each version (the start of the NSO
    /// header's 0x40..0x60, upper-case hex), where known: the recompiled
    /// code is made for that build.
    pub builds: &'static [(u32, &'static str)],
}

/// Every game in SUPPORTED has an entry (a test checks).
pub const TESTED: &[Tested] = &[
    Tested {
        title_id: 0x01008db008c2c000,
        base: true,
        update: Some((458752, "1.3.2")),
        also: &[],
        dlc: &[(0x01008db008c2d001, "The Isle of Armor"), (0x01008db008c2d002, "The Crown Tundra")],
        builds: &[(0, "B56CA071216570E8943206F10C3F3F2FC9EEE918"), (458752, "A16802625E7826BF83B6F9708E475B912A9AB7DF")],
    },
    Tested {
        title_id: 0x01006f8002326000,
        base: true,
        update: Some((2228224, "3.0.3")),
        // "Update 28" in Homeport's list: played on a Steam Deck.
        also: &[(1835008, "2.0.6")],
        dlc: &[
            (0x01006f80023273e8, "Happy Home Paradise"),
            (0x01006f800232712d, "Nintendo Switch Online items"),
            (0x01006f800232712c, "Special Order Ticket"),
        ],
        builds: &[(0, "7FC1BAFF976AECA414520CB89F4616CB"), (2228224, "FF1D1C05670DB6021C85B624A710B963")],
    },
    Tested {
        title_id: 0x01006bb00c6f0000,
        base: true,
        update: Some((131072, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(0, "AE16F71E002AF8CB059A9A74C4D90F34BA984892"), (131072, "909E904AF78AC1B8DEEFE97AB2CCDB51968F0EC7")],
    },
    Tested {
        title_id: 0x0100000000010000,
        base: true,
        update: Some((262144, "1.3.0")),
        also: &[],
        dlc: &[],
        builds: &[(0, "3CA12DFAAF9C82DA064D1698DF79CDA1"), (262144, "B424BE150A8E7D78701CBE7A439D9EBF")],
    },
    Tested {
        title_id: 0x01006a800016e000,
        // The base game on its own was never played (13.0.5 is what the
        // fixes and online play are made for).
        base: false,
        update: Some((2031616, "13.0.5")),
        also: &[],
        dlc: &[],
        builds: &[(2031616, "21450C647B8C5940ED5B68218EA128FD3C5D597D")],
    },
    Tested {
        title_id: 0x0100abf008968000,
        base: false,
        update: Some((458752, "1.3.2")),
        also: &[],
        dlc: &[(0x0100abf008969001, "The Isle of Armor"), (0x0100abf008969002, "The Crown Tundra")],
        builds: &[(458752, "A3B75BCD3311385AEED67FBEEB79CBB7BF02F471")],
    },
    Tested {
        title_id: 0x0100a3d008c5c000,
        base: false,
        update: Some((786432, "4.0.0")),
        also: &[],
        dlc: &[],
        builds: &[(786432, "421C5411B487EB4D049DD065FEC9547773E8E598")],
    },
    Tested {
        title_id: 0x01008f6008c5e000,
        base: false,
        update: Some((786432, "4.0.0")),
        also: &[],
        dlc: &[],
        builds: &[(786432, "709BFD66115298640155FCC4979DBA151C7CC79A")],
    },
    Tested {
        title_id: 0x01004d300c5ae000,
        // Played without an update and with its 1.1.0 update.
        base: true,
        update: Some((65536, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(0, "D9BA7DB72FFAFECD07F5F5535DEC05734E59BCE1"), (65536, "A6CE40DC3AEDB1BECACD2F1FF4515307C7F2E630")],
    },
    Tested {
        title_id: 0x010028600ebda000,
        base: false,
        update: Some((262144, "1.2.2")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "635FE25C7CB69847F41B49F19CD9AA8942BF1B50")],
    },
    Tested {
        title_id: 0x01008cf01baac000,
        base: false,
        update: Some((196608, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(196608, "9F221E1AFA65BA5443E955158AB97DA871E5E41F")],
    },
    Tested {
        title_id: 0x0100bde00862a000,
        base: false,
        update: Some((786432, "3.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(786432, "32487E7E3D94954E6EB824ABE489B2FC")],
    },
    Tested {
        title_id: 0x0100c9c00e25c000,
        base: false,
        update: Some((262144, "4.0.0")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "C83882F4352BC4D9BBA8E0907A414C46A2DAD23E")],
    },
    Tested {
        title_id: 0x01007ef00011e000,
        base: false,
        update: Some((1114112, "1.9.0")),
        also: &[],
        dlc: &[],
        builds: &[(1114112, "CD57B23FA4BBAD65803D9788C01821EE")],
    },
    Tested {
        title_id: 0x010093801237c000,
        base: false,
        update: Some((327680, "2.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "646761F643AFEBB379EDD5E6A5151AF2CEF93DC1")],
    },
    Tested {
        title_id: 0x010069401adb8000,
        base: false,
        update: Some((262144, "1.05")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "C841FFE2717FF03A13990480C51DA73F091C04FA")],
    },
    Tested {
        title_id: 0x01001f5010dfa000,
        base: false,
        update: Some((262144, "1.1.1")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "AEE8F150DDA1B5A838806E1A5EA6827AD9F3C51E")],
    },
    Tested {
        title_id: 0x0100c3601518c000,
        base: false,
        update: Some((1769472, "1.5.1.1")),
        also: &[],
        dlc: &[],
        builds: &[(1769472, "5308BB031E15A89EF8223B5F0F8431FA75CCE6FE")],
    },
    Tested {
        title_id: 0x0100606026f12000,
        // Played with its 1.0.1 update only.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "84E182F72EE1DA4F477804BD05B54C15")],
    },
    Tested {
        title_id: 0x0100dca0064a6000,
        // Played with its 1.4.0 update only (the Multiplayer Pack DLC
        // untested).
        base: false,
        update: Some((327680, "1.4.0")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "79E5950FFA85ACF63E28C9AEC051EAC27D6F7F8D")],
    },
    Tested {
        title_id: 0x010055d009f78000,
        // Played with its 1.2.0 update only.
        base: false,
        update: Some((327680, "1.2.0")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "89048449BA238C8CF565518B83BF02D3")],
    },
    Tested {
        title_id: 0x0100a3900c3e2000,
        // Played without an update and with its 1.0.1 update.
        base: true,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(0, "BDD6DC7DA7A69290B443DB41243319D6547C3D24"), (65536, "E74395F066FD8CCB51EC17B39B3DA2C8CF520089")],
    },
    Tested {
        title_id: 0x0100ecd018ebe000,
        // Played with its 1.0.1 update. 1.0.0 (main build ID
        // 78F37BB55D015BE3B368EC22AF595455F1544DC1) prepares and is to
        // follow once played: then base: true and its build here.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "0EFFE4AF1DEC3A7966B934D4A7C3D2BF566A9C62")],
    },
    Tested {
        title_id: 0x0100eb500d92e000,
        // Played with its 1.0.21 and 1.0.22 updates (1.0.22, the newest, is
        // the one to use). Its 49 DLC packs were played too, but aren't
        // listed: DLC is never needed, and the list would name every pack
        // beside Updates and DLC.
        base: false,
        update: Some((1441792, "1.0.22")),
        also: &[(1376256, "1.0.21")],
        dlc: &[],
        builds: &[
            (1376256, "5B9F3169F8C113B534F67636C01652FB6969D872"),
            (1441792, "CFB78C2488245FF68DD4F34C498D708AAA48CB7E"),
        ],
    },
    Tested {
        title_id: 0x01003f80212d8000,
        // Played with its 1.0.15 update (the only one tested; the
        // recompile settings in games/01003f80212d8000.recomp.toml are
        // addresses of its code). No DLC.
        base: false,
        update: Some((983040, "1.0.15")),
        also: &[],
        dlc: &[],
        builds: &[(983040, "D467E8A4EE2A32FA204FD2A2D320519D")],
    },
    Tested {
        title_id: 0x01002da013484000,
        // Played with its 1.0.1 update only.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "5441AF3C89F97E1D25A8CCF14C742BF82336D8A8")],
    },
    Tested {
        title_id: 0x0100152000022000,
        // Played with its 4.0.1 update and the Booster Course Pass (one
        // add-on, waves 1-6; the courses themselves are in the update).
        base: false,
        update: Some((1507328, "4.0.1")),
        also: &[],
        dlc: &[(0x0100152000023001, "Booster Course Pass")],
        builds: &[(1507328, "158C0C7399AABD7BF83795C2EF3484C700000000")],
    },
    Tested {
        title_id: 0x010090c022978000,
        // The Nintendo Switch 2 edition (the native one; the Switch's is a
        // cloud version), without updates: the launcher (program 0, its
        // build below) and Kingdom Hearts Final Mix (program 1) played; the
        // other programs are prepared with it (support::check takes them
        // by the title).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "95CB70F6AC62647258336DFEBDEA37427F933995")],
    },
    Tested {
        title_id: 0x010076f0049a2000,
        // Played with its 1.1 update only: the opening, the menus, a new
        // game through the prologue's cutscenes to the graveyard fight and
        // its combat lessons, saving and continuing from a checkpoint.
        base: false,
        update: Some((65536, "1.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "1F4A4708615F76F7CAD4F12B5C41780600000000")],
    },
    Tested {
        title_id: 0x0100f43008c44000,
        // Update 2.0.2 with the Mega Dimension DLC: a new game from the
        // start through Lumiose City, the first battles, Hotel Z, the
        // Pokémon Center and catching in Wild Zone 1; a 2-hour run.
        base: false,
        update: Some((393216, "2.0.2")),
        also: &[],
        dlc: &[(0x0100f43008c45002, "Mega Dimension")],
        builds: &[(393216, "B1F12FD919EAE86AB8A978317677E64BCE443D1F")],
    },
    Tested {
        title_id: 0x010025b0100d0000,
        // Played with its 1.0.5 update (title screen, the opening, walking
        // on the beach); the base game on its own wasn't tried.
        base: false,
        update: Some((327680, "1.0.5")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "49A60B9FB8A62BF3E75E91325E8DF745")],
    },
    Tested {
        title_id: 0x010068f00aa78000,
        // Played with its 1.1.0 update only: the title, a new game's
        // opening, pushing the car and walking in Hammerhead.
        base: false,
        update: Some((65536, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "CEED69743F258249BC58CCAEFC291B41")],
    },
    Tested {
        title_id: 0x010018e011d92000,
        // A Unity game. Played with its 1.1.1 update (the intro to the first
        // battle), then with 1.3.0 (the one most players have): a 1.1.1 save
        // continued in Twinleaf Town at 30 fps.
        base: false,
        update: Some((196608, "1.3.0")),
        also: &[(131072, "1.1.1")],
        dlc: &[],
        builds: &[(131072, "3C70CAE153DF0B4F8A7B24C60FD8D0E700000000"), (196608, "5D3A3B56321FFD4CB5B5AEDC62550AFB00000000")],
    },
    Tested {
        title_id: 0x0100000011d90000,
        // Shining Pearl's twin (the same game, its own build of the code),
        // with its 1.3.0 update: the title, a new game's intro, Twinleaf
        // Town, saving and continuing.
        base: false,
        update: Some((393216, "1.3.0")),
        also: &[],
        dlc: &[],
        builds: &[(393216, "94CEAE325C205C4B9D6F7235552F28FD00000000")],
    },
    Tested {
        title_id: 0x01003d200baa2000,
        // A Unity game, 1.0.2 update only (the newest). NOT READY: plays
        // the opening, quiz, names and Tiny Woods B1F (Dec 24); the rescue
        // base, saving and continuing are untested: do not merge before.
        base: false,
        update: Some((131072, "1.0.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "3AB632DEE82D59448599B2291F30994A00000000")],
    },
    Tested {
        title_id: 0x01007960049a0000,
        // Played with its 1.2 update only: the opening, the title and
        // menus, a new game through the prologue's cutscenes and combat
        // lessons, the fight on the fighter jets and the Belief boss fight.
        base: false,
        update: Some((131072, "1.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "F19B2E01E1794F933A9720C1404BB6F600000000")],
    },
    Tested {
        title_id: 0x01004a4010fea000,
        // Played with its 1.2.0 update only.
        base: false,
        update: Some((131072, "1.2.0")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "B47CC79B88B7091EA514B2B725C50AE01C6F00DF")],
    },
    Tested {
        title_id: 0x01006d0017f7a000,
        // Played without an update (1.0.0): the only version tested.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "59874C9B530095ACE0298B938D8E5EA7")],
    },
    Tested {
        title_id: 0x0100b7c00933a000,
        // Played with its 2.0.1 update (Unreal Engine 4.26), the version
        // Pluckomp (the Pikmin 4 recompilation) supports too; 2.0.0 was the
        // first one brought up, and is no longer offered.
        base: false,
        update: Some((393216, "2.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(393216, "68DA496F6FA84150B423F13C6C426E7F")],
    },
    Tested {
        title_id: 0x010015100b514000,
        // Played with its 1.2.1 update. Its 1.0.0 played to the first
        // course on its own, but the recompiled code is 1.2.1's now.
        base: false,
        update: Some((327680, "1.2.1")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "FF773E90972D544EB79406EAA65396D53C43EFB9")],
    },
    Tested {
        title_id: 0x0100bc0018138000,
        // Played with its 1.0.1 update (a Unity game); the base game's
        // opening was played too, before the update was at hand.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "97F9664CFB2721546954CDEB3B303A4C")],
    },
    Tested {
        title_id: 0x010019401051c000,
        base: false,
        update: Some((393216, "1.3.2")),
        also: &[],
        dlc: &[],
        builds: &[(393216, "2E90F0815B1F92A1CBF013B3F4D358F41D729F4E")],
    },
    Tested {
        title_id: 0x010051f0207b2000,
        // Played with its 1.0.4 update only.
        base: false,
        update: Some((262144, "1.0.4")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "B39FEF373FB12154385D012AAB3BC99EF2944470")],
    },
    Tested {
        title_id: 0x0100554023408000,
        // FireRed and LeafGreen (FIRERED_LEAFGREEN): one program, the game
        // without updates (v0) for every title. FireRed (English): played on Windows (Dec 24) at 60 fps with sound: a new game to the first battle, saving and continuing.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "6A339FE6032F5ECD91685850803C6EEA146A9539")],
    },
    Tested {
        title_id: 0x01004b3023412000,
        // FireRed (French): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "26495A5EACB806A9494EDA71F11F963A71C61192")],
    },
    Tested {
        title_id: 0x01007f8023416000,
        // FireRed (German): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "21F91CE6A1F4AE0DB849896FEFBF0022AAC3438D")],
    },
    Tested {
        title_id: 0x010092302342a000,
        // FireRed (Italian): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "25C4FA137A27DBF1FFC3381CB5DFD0E86C63530C")],
    },
    Tested {
        title_id: 0x01006fa0233f8000,
        // FireRed (Japanese): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "75A8220063890BCDD83FEE1989CF8532526978B2")],
    },
    Tested {
        title_id: 0x0100eb702342c000,
        // FireRed (Spanish): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "6C9770F51B9FF125BD42AE27039974CBE178C136")],
    },
    Tested {
        title_id: 0x010034d02340e000,
        // LeafGreen (English): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "A8DD9BCC29745AE5BE9635A11A42DCBD90071181")],
    },
    Tested {
        title_id: 0x010087c02342e000,
        // LeafGreen (French): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "0AD290130BA7A758616755DC235334DC52FBEECD")],
    },
    Tested {
        title_id: 0x0100fd6023430000,
        // LeafGreen (German): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "0ADB6989E3B08EC716FCDF72A09705EA9ADE7D61")],
    },
    Tested {
        title_id: 0x01005c7023432000,
        // LeafGreen (Italian): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "BB9F6993C7D8588BD7625BAB034F5D064B1C8303")],
    },
    Tested {
        title_id: 0x0100f1e0233fa000,
        // LeafGreen (Japanese): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "649312BB01B5B6575D1C2AE4F9A1D0107099B577")],
    },
    Tested {
        title_id: 0x01002b5023434000,
        // LeafGreen (Spanish): a new game to Pallet Town and saving (Dec 24).
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "785613AB702742692DA85C2B6B92679511BCB22B")],
    },
    Tested {
        title_id: 0x010003f003a34000,
        // Played with its 1.0.2 update only: the intro, a new game, the
        // house, Pallet Town, Oak on Route 1, catching the partner, the lab,
        // saving and continuing.
        base: false,
        update: Some((131072, "1.0.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "C208DB6A4EF4361F28B8402BE0F7CD9A00000000")],
    },
    Tested {
        title_id: 0x0100187003a36000,
        // The same code as Let's Go, Pikachu! in a build of its own; played
        // with its 1.0.2 update only: the intro, a new game, saving.
        base: false,
        update: Some((131072, "1.0.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "5831EC64D6B696FD69E69505821B97B100000000")],
    },
    Tested {
        title_id: 0x0100a9400c9c2000,
        // 32-bit (AArch32), recompiled by the A32 path; the game without an
        // update (1.0.0). Played on Windows (Dec 24-25) at 30 fps: a new
        // game, the opening movies, the Topic tutorial, free roam in Daitama
        // OBS, saving and continuing; Steam Deck: continuing at 30 fps.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "33463E11899166BB7AE62BF8574B571D37F90593")],
    },
    Tested {
        title_id: 0x010099c022b96000,
        // Super Mario Galaxy, the 2025 Nintendo Switch release (not Super
        // Mario 3D All-Stars), with its 1.3.1 update (the game alone wasn't
        // tried). Nintendo's Wii emulator with the game compiled ahead of
        // time; it draws through Vulkan (vkhle). Played on Windows at 60 fps
        // (Dec 27): a new file into the Star Festival, saving and continuing.
        base: false,
        update: Some((327680, "1.3.1")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "9D08CADCBCC1CEA428381745291F8BC2B0B13F4E")],
    },
    Tested {
        title_id: 0x0100fd8022daa000,
        // Super Mario Galaxy 2, the 2025 Nintendo Switch release, with its
        // 1.3.1 update (the game alone wasn't tried): the same program as
        // Super Mario Galaxy. Played on Windows at 60 fps (Dec 27): a new
        // file, the storybook opening level, saving and continuing.
        base: false,
        update: Some((327680, "1.3.1")),
        also: &[],
        dlc: &[],
        builds: &[(327680, "7FF9F6FE1D509C76153E927E2A6CF8CCC9C4F6C2")],
    },
    Tested {
        title_id: 0x010074f013262000,
        // Update 3.0.0 with the Expansion Pass (waves 1 to 4, Future
        // Redeemed included). On Windows (Dec 27) at 30 fps: a new game, the
        // opening movie, the first events and the first battle tutorial with
        // sound; a 100% save made on the Switch (game version 1.3.0, DLC)
        // loads from the load menu (pictures shown) into the City at 30 fps,
        // saving and continuing work. Steam Deck (a short check): the title
        // at 30 fps, and a save loads into the world at 21-30 fps with at
        // most 2.13 GB of graphics memory (quirks: set_import_written; it
        // was 7.48 GB before). Longer Deck play untested.
        base: false,
        update: Some((786432, "3.0.0")),
        also: &[],
        dlc: &[
            (0x010074f013263001, "Expansion Pass Wave 1"),
            (0x010074f013263002, "Expansion Pass Wave 2"),
            (0x010074f013263003, "Expansion Pass Wave 3"),
            (0x010074f013263004, "Expansion Pass Wave 4: Future Redeemed"),
        ],
        builds: &[(786432, "53C172986A67666338092FDE550DC058633EF211")],
    },
    Tested {
        title_id: 0x0100e95004038000,
        // Update 3.0.1 with its DLC (Torna ~ The Golden Country, the
        // Expansion Pass packs, the Japanese voices and the item packs). On
        // Windows (Jan 1 2027) at 30 fps: the title, a new game, the opening
        // movie and the first events with sound and subtitles, the first
        // battle, walking around Argentum, saving and continuing. The game
        // alone (1.0.0) and earlier updates weren't tried.
        base: false,
        update: Some((1114112, "3.0.1")),
        also: &[],
        dlc: &[
            (0x0100e95004039001, "Torna ~ The Golden Country"),
            (0x0100e95004039002, "New Quests Pack"),
            (0x0100e95004039003, "New Rare Blade Pack"),
            (0x0100e95004039004, "New Challenge Mode Pack"),
            (0x0100e95004039005, "Helpful Items Pack"),
            (0x0100e95004039006, "My Nintendo Bonus Items"),
            (0x0100e95004039063, "Japanese Voice Pack"),
        ],
        builds: &[(1114112, "4F5C96E2D97F45AC288BC67613EBEF0A")],
    },
    Tested {
        title_id: 0x010015e00a1f8000,
        // Unity (as Sports Story). Played with its 1.0.1 update only; the
        // base game on its own wasn't tried.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "0F109066E62B8A469E88DBB785D649FC")],
    },
    Tested {
        title_id: 0x01006b601380e000,
        // Kirby's Return to Dream Land Deluxe without an update (1.0.0), the
        // only version tested: the opening, the online prompt, the map,
        // Stage 1-1 and Lor Starcutter at 60 fps on Windows; saving and
        // continuing. Updates (1.0.1 on) are untested.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "FA24EA3C3A512C072A2062556C9C9692B3E6ACE1")],
    },
    Tested {
        title_id: 0x0100f2c0115b6000,
        // Tears of the Kingdom with its 1.5.0 update, the only version
        // tested: the opening and Great Sky Island at about 30 fps on
        // Windows, Ultrahand, saving and continuing. The Steam Deck is
        // untested.
        base: false,
        update: Some((786432, "1.5.0")),
        also: &[],
        dlc: &[],
        builds: &[(786432, "E14FEFF36CC9362C59B5C36D4D51FCC95343AAEB")],
    },
    Tested {
        title_id: 0x01007330027ee000,
        // Ultra Street Fighter II: The Final Challengers with its update
        // v131072 (the game calls it 1.1.1; the base game alone wasn't
        // tried). Played on Windows at 60 fps (Dec 27-28): the title, a
        // full Arcade fight, Versus with a second player, the Options and
        // continuing after a restart (options kept).
        base: false,
        update: Some((131072, "1.1.1")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "8726F5E816B001B2AF588DF35996C4C0")],
    },
    Tested {
        title_id: 0x01009b90006dc000,
        // Super Mario Maker 2 with its 3.0.3 update, the only version tested
        // on Windows. Course World (online) needs Nintendo's servers and
        // doesn't work.
        base: false,
        update: Some((458752, "3.0.3")),
        also: &[],
        dlc: &[],
        builds: &[(458752, "C2DC405AC414C37C8B1C50219C7A0F0C")],
    },
    Tested {
        title_id: 0x0100c2500fc20000,
        // Splatoon 3 with update 12.0.1 and its add-ons, offline only (the
        // network reads as unavailable). Tested on Windows: character
        // creation and the Splatlands tutorial up to its "look left and
        // right" lesson (ink swimming and wall climbing work), 19 minutes
        // without a crash. Saving, Splatsville and Hero Mode are untested.
        base: false,
        update: Some((2883584, "12.0.1")),
        also: &[],
        dlc: &[(0x0100c2500fc21065, "Expansion Pass: Inkopolis"), (0x0100c2500fc21066, "Expansion Pass: Side Order")],
        builds: &[(2883584, "90550D9101B015325E1A1C2D4195ADB462422D52")],
    },
    Tested {
        title_id: 0x010049900f546000,
        // Super Mario 3D All-Stars with update 1.1.4, the only version tested
        // (the game alone wasn't tried): the launcher and three programs,
        // each converted at Prepare (...001 Super Mario 64, ...002 Sunshine,
        // ...003 Galaxy). On Windows (Dec 28, from a fresh Prepare as the app
        // does it): Super Mario 64 started from the launcher, title, a new
        // file, the castle grounds and the castle's hall at 30 fps (its code
        // generator, nn::jit, runs in the runtime and its code is
        // interpreted); Sunshine the opening onto Delfino Airstrip at 30 fps;
        // Galaxy (32-bit) a file into the Star Festival at 60 fps, the file
        // kept after a restart. Untested: Super Mario 64's courses and its
        // saving (no star collected), sound, the Steam Deck. Players test.
        base: false,
        update: Some((393216, "1.1.4")),
        also: &[],
        dlc: &[],
        builds: &[(393216, "7F54BCFB4062DCD911EEBC66BD07832492042D81")],
    },
    Tested {
        title_id: 0x010081b01777c000,
        // Theatrhythm Final Bar Line with its 1.0.5 update, the only version
        // tested on Windows, with its 18 DLC packs.
        base: false,
        update: Some((327680, "1.0.5")),
        also: &[],
        dlc: &[
            (0x010081b01777d001, "Premium Digital Deluxe Edition"),
            (0x010081b01777d002, "Digital Deluxe Edition"),
            (0x010081b01777d003, "SaGa Pack"),
            (0x010081b01777d004, "SaGa Pack Vol. 3"),
            (0x010081b01777d005, "SaGa Pack Vol. 2"),
            (0x010081b01777d006, "Mana Pack"),
            (0x010081b01777d007, "Mana Pack Vol. 2"),
            (0x010081b01777d008, "Chrono Pack"),
            (0x010081b01777d009, "Chrono Pack Vol. 2"),
            (0x010081b01777d00a, "The World Ends With You Pack"),
            (0x010081b01777d00b, "NieR Pack Vol. 2"),
            (0x010081b01777d00c, "NieR Pack"),
            (0x010081b01777d00d, "Octopath Traveler Pack"),
            (0x010081b01777d00e, "Live A Live Pack"),
            (0x010081b01777d00f, "Xenogears Pack"),
            (0x010081b01777d010, "Bravely Default Pack"),
            (0x010081b01777d011, "Final Fantasy XVI Pack"),
            (0x010081b01777d012, "Warriors of Light Musician Set"),
        ],
        builds: &[(327680, "5CC7A76ED820CF4C45AA7B935C79307F")],
    },
    Tested {
        title_id: 0x0100d9f01d474000,
        // Rhythm Heaven Groove 1.0.0 (the game card, no update), the only
        // version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "03FF4A3BEC96BDE3A2E37CE3AA4CAA0CAE8935A8")],
    },
    Tested {
        title_id: 0x01000f1021fb0000,
        // Dragon Quest Monsters: The Withered World with its 1.0.1 update
        // (Unreal Engine, NintendoSDK 21.4), the only version tested; its
        // DLC packs were not.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "0AB1F8E1ADFA54161A7E80B8C69FEABB")],
    },
    Tested {
        title_id: 0x0100770008dd8000,
        // Monster Hunter Generations Ultimate with its 1.4.0 update (32-bit,
        // Capcom's MT Framework), the only version tested.
        base: false,
        update: Some((262144, "1.4.0")),
        also: &[],
        dlc: &[],
        builds: &[(262144, "FB08F1D20FD1204FE7070672777F869B")],
    },
    Tested {
        title_id: 0x0100a250097f0000,
        // Dragon Ball FighterZ with its 1.50 update (Unreal Engine 4), the
        // only version tested, on Windows; its DLC characters are
        // optional, so none is required.
        base: false,
        update: Some((1703936, "1.50")),
        also: &[],
        dlc: &[],
        builds: &[(1703936, "39ADB54619956C8E93D3A37777F32ECE")],
    },
    Tested {
        title_id: 0x0100a6301214e000,
        // Fire Emblem Engage 1.0.0 (no update; Unity IL2CPP), the only
        // version tested, on Windows. Its DLC (Expansion Pass wave 1, the
        // Order of Heroes item set) is optional, so none is required.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "E7E1382D5EB931B0D4BDA894B707AC92")],
    },
    Tested {
        title_id: 0x0100c1f0051b6000,
        // Donkey Kong Country: Tropical Freeze with its 1.0.2 update
        // (Retro Studios' engine, NintendoSDK 4.4), the only version tested,
        // on Windows; its recompile settings and code patch are for 1.0.2.
        base: false,
        update: Some((131072, "1.0.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "F48BD40D89B529C114F17C7909FE6AA4")],
    },
    Tested {
        title_id: 0x010012101468c000,
        // Metroid Prime Remastered without an update (1.0.0, the version
        // the game has shipped as), the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "67C9CA1428222752F951021464A7B3597EB98FEC")],
    },
    Tested {
        title_id: 0x010021a0197ba000,
        // Picross S9 1.0.1 (update v65536; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "B89166B276B4EA41AA2FB243172B7B94")],
    },
    Tested {
        title_id: 0x01002ce017d26000,
        // Picross S8 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "8DC7537C47D3AC4F998A5231204D9C0B")],
    },
    Tested {
        title_id: 0x01009b2016104000,
        // Picross S7 1.2.0 (update v131072; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((131072, "1.2.0")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "528B2E6D6D8A5C448471B84D4D54836F")],
    },
    Tested {
        title_id: 0x010025901432a000,
        // Picross S6 1.3.2 (update v458752; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((458752, "1.3.2")),
        also: &[],
        dlc: &[],
        builds: &[(458752, "326A52AB85E21B41BCC5ABAED43A9071")],
    },
    Tested {
        title_id: 0x0100ac30133ec000,
        // Picross S5 1.3.2 (update v589824; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((589824, "1.3.2")),
        also: &[],
        dlc: &[],
        builds: &[(589824, "8437B2F0AABA5C40AC8F3BE47070F855")],
    },
    Tested {
        title_id: 0x0100c250115dc000,
        // Picross S4 1.4.2 (update v655360; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((655360, "1.4.2")),
        also: &[],
        dlc: &[],
        builds: &[(655360, "1D49A7937187F94C884C65B2A6A214FB")],
    },
    Tested {
        title_id: 0x010079200d330000,
        // Picross S3 1.5.3 (update v720896; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((720896, "1.5.3")),
        also: &[],
        dlc: &[],
        builds: &[(720896, "7B2A38A86026464C8B4D4D3FFEE0AABC")],
    },
    Tested {
        title_id: 0x0100c9600a88e000,
        // Picross S2 1.5.3 (update v524288; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((524288, "1.5.3")),
        also: &[],
        dlc: &[],
        builds: &[(524288, "41F118C8371C79478EE2CDF9EA5038FF")],
    },
    Tested {
        title_id: 0x0100ba0003eea000,
        // Picross S 1.6.2 (update v589824; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((589824, "1.6.2")),
        also: &[],
        dlc: &[],
        builds: &[(589824, "3B86BA97F214EA43929E3A4A0947BF1B")],
    },
    Tested {
        title_id: 0x010015101def8000,
        // Picross S NAMCO legendary edition 1.0.2 (update v131072; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((131072, "1.0.2")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "B67A696A58FF1FAA912BF917AD5E4814")],
    },
    Tested {
        title_id: 0x0100d730260e4000,
        // Picross S KONAMI ANTIQUES edition 1.0.1 (update v65536; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "1BC38E7887E51D67C7FC3FD8769079EA")],
    },
    Tested {
        title_id: 0x01002b901fa74000,
        // Picross S Doraemon & F Characters Edition 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "EDF8578A6CC16A6185679A63960314BD")],
    },
    Tested {
        title_id: 0x01006e8027dae000,
        // Picross S CLIMAX 1.0.1 (update v65536; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((65536, "1.0.1")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "656F17F35EB0EE08065A2B946EC13963")],
    },
    Tested {
        title_id: 0x010061501e5c4000,
        // Picross -LogiartGrimoire- 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "E466B5D8C7E46995BFCEB4E042930425")],
    },
    Tested {
        title_id: 0x01009ad023f90000,
        // Picross S CAPCOM CLASSICS edition 1.0.3 (update v196608; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((196608, "1.0.3")),
        also: &[],
        dlc: &[],
        builds: &[(196608, "F1D6626D46BA5D08AF0849EB1DF96B8E")],
    },
    Tested {
        title_id: 0x0100122023706000,
        // Picross S SNK CLASSICS & NEOGEO edition 1.0.3 (update v196608; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((196608, "1.0.3")),
        also: &[],
        dlc: &[],
        builds: &[(196608, "423396DFE9C6BB0E5981B330BEBB0FFE")],
    },
    Tested {
        title_id: 0x01004b100bda2000,
        // Kemono Friends Picross 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "B3A956031CEE684B8A4DF42874CB3E00")],
    },
    Tested {
        title_id: 0x010012100e8dc000,
        // Picross Lord of the Nazarick 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "2424ACA935DD5F4188D5BAFB92A83504")],
    },
    Tested {
        title_id: 0x0100f08018840000,
        // Picross X: Picbits vs Uzboross 1.1.0 (update v131072; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((131072, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "4F0F49E2051B074B56FB00D7A596A592")],
    },
    Tested {
        title_id: 0x01003d2020aba000,
        // Picross: Juufuutei Raden's Guide for Pixel Museum 1.1.1 (update v458752; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((458752, "1.1.1")),
        also: &[],
        dlc: &[],
        builds: &[(458752, "03593D1E49EBF42A167ED7015BB33243")],
    },
    Tested {
        title_id: 0x01004c602018a000,
        // PICROSS Records of The Shield Hero 1.0.0 (no update; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: true,
        update: None,
        also: &[],
        dlc: &[],
        builds: &[(0, "4252758DF60A9ACB4B226962E97E26E6")],
    },
    Tested {
        title_id: 0x010089701567a000,
        // Picross S GENESIS & Master System edition 1.1.0 (update v65536; Jupiter, Unity IL2CPP),
        // the only version tested, on Windows.
        base: false,
        update: Some((65536, "1.1.0")),
        also: &[],
        dlc: &[],
        builds: &[(65536, "3F6E693178118A4D9996A45CDC289A7A")],
    },
    Tested {
        title_id: 0x0100c9c022fc2000,
        // Fast & Furious: Arcade Edition with its v1.908 update (v131072;
        // Unity 2022.3 IL2CPP), the only version tested, on Windows.
        base: false,
        update: Some((131072, "1.908")),
        also: &[],
        dlc: &[],
        builds: &[(131072, "9D2BAA0D7724129680EA4455042387CE")],
    },
];

/// Games that are being brought up but are not released: not in SUPPORTED,
/// so not in Homeport's list, and Prepare refuses them exactly like a game
/// Homeport doesn't support, unless a developer sets SWRC_ALLOW_UNRELEASED=1.
/// Then they are checked against their entry here like a released game.
pub const UNRELEASED: &[(&str, Tested)] = &[];

/// The environment variable that lets developers prepare the UNRELEASED games.
pub const UNRELEASED_OVERRIDE: &str = "SWRC_ALLOW_UNRELEASED";

/// Whether SWRC_ALLOW_UNRELEASED is set (to anything but empty or 0).
pub fn unreleased_allowed() -> bool {
    std::env::var(UNRELEASED_OVERRIDE).is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

fn unreleased(title_id: u64) -> Option<&'static (&'static str, Tested)> {
    UNRELEASED.iter().find(|(_, t)| t.title_id == title_id)
}

/// The table's entry for a game (an UNRELEASED game's only with
/// SWRC_ALLOW_UNRELEASED set).
pub fn tested(title_id: u64) -> Option<&'static Tested> {
    TESTED
        .iter()
        .find(|t| t.title_id == title_id)
        .or_else(|| unreleased(title_id).filter(|_| unreleased_allowed()).map(|(_, t)| t))
}

impl Tested {
    /// The versions Homeport prepares, oldest first: (version number, the
    /// version players see; 0 = the game without an update).
    pub fn allowed(&self) -> Vec<(u32, &'static str)> {
        let mut v: Vec<(u32, &'static str)> = Vec::new();
        if self.base {
            v.push((0, "1.0.0"));
        }
        v.extend(self.update);
        v.extend(self.also.iter().copied());
        v.sort_by_key(|(n, _)| *n);
        v.dedup_by_key(|(n, _)| *n);
        v
    }

    /// The version players see for a version number Homeport knows.
    pub fn shown(&self, version: u32) -> Option<&'static str> {
        self.allowed().into_iter().find(|(n, _)| *n == version).map(|(_, s)| s)
    }
}

/// The environment variable that lets developers prepare anything.
pub const OVERRIDE: &str = "SWRC_ALLOW_UNSUPPORTED";

/// Whether SWRC_ALLOW_UNSUPPORTED is set (to anything but empty or 0).
pub fn override_set() -> bool {
    std::env::var(OVERRIDE).is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

/// Why a game can't be prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The game isn't one Homeport supports.
    NotSupported { title_id: u64 },
    /// A supported game, but not a version Homeport prepares. `have` is the
    /// player's version in words.
    WrongVersion { title_id: u64, have: String },
    /// The right version number, but the game's code is another build.
    WrongBuild { title_id: u64, have: String, found: String, expected: &'static str },
}

/// The start of the line `swrc` prints when Prepare's version check refuses
/// a game (`refusal_line`), read back by Homeport's window.
pub const REFUSAL_LINE: &str = "Version check: ";

impl Refusal {
    /// The refusal in one fixed word: "not supported", "missing update" (the
    /// game without an update it needs), "wrong update" or "wrong build".
    pub fn word(&self, version: u32) -> &'static str {
        match self {
            Refusal::NotSupported { .. } => "not supported",
            Refusal::WrongVersion { .. } if version == 0 => "missing update",
            Refusal::WrongVersion { .. } => "wrong update",
            Refusal::WrongBuild { .. } => "wrong build",
        }
    }
}

/// "Version check: wrong update, title 01004a4010fea000, version 65536":
/// only fixed words and the two numbers.
pub fn refusal_line(r: &Refusal, title_id: u64, version: u32) -> String {
    format!("{REFUSAL_LINE}{}, title {title_id:016x}, version {version}", r.word(version))
}

/// The last `refusal_line` in `log`: its word, title ID and version.
pub fn read_refusal_line(log: &str) -> Option<(&'static str, u64, u32)> {
    log.lines().rev().find_map(|l| read_check_line(l).filter(|(w, ..)| *w != PASSED))
}

/// The word of `passed_line`.
const PASSED: &str = "passed";

/// "Version check: passed, title 0100bc0018138000, version 65536": the game
/// and version Prepare's version check let through, so that a step failing
/// after it (a damaged dump at Extract) is reported with its version, not
/// as "other" (the folder has no meta.json yet).
pub fn passed_line(title_id: u64, version: u32) -> String {
    format!("{REFUSAL_LINE}{PASSED}, title {title_id:016x}, version {version}")
}

/// The last `passed_line` in `log`: the title ID and version.
pub fn read_passed_line(log: &str) -> Option<(u64, u32)> {
    log.lines().rev().find_map(|l| read_check_line(l).filter(|(w, ..)| *w == PASSED)).map(|(_, t, v)| (t, v))
}

/// One version check line: its word, title ID and version.
fn read_check_line(line: &str) -> Option<(&'static str, u64, u32)> {
    let line = line.trim().strip_prefix(REFUSAL_LINE)?;
    let mut parts = line.split(", ");
    let word = parts.next()?;
    let word = [PASSED, "not supported", "missing update", "wrong update", "wrong build"].into_iter().find(|w| *w == word)?;
    let title = u64::from_str_radix(parts.next()?.strip_prefix("title ")?, 16).ok()?;
    let version = parts.next()?.strip_prefix("version ")?.parse().ok()?;
    parts.next().is_none().then_some((word, title, version))
}

/// The version players see in an update's file name ("Game [v262144][1.1.1].nsp"
/// gives "1.1.1"), if it says.
pub fn version_in_name(file_name: &str) -> Option<String> {
    file_name
        .split('[')
        .skip(1)
        .filter_map(|p| p.split(']').next())
        .find(|p| {
            let parts: Vec<&str> = p.split('.').collect();
            parts.len() >= 2 && parts.iter().all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_owned)
}

/// A version in words: the table's name for it, else `hint` (from the
/// update's file name), else its number.
pub fn describe(title_id: u64, version: u32, hint: Option<&str>) -> String {
    if version == 0 {
        return "1.0.0 (no update)".to_owned();
    }
    if let Some(s) = tested(title_id).and_then(|t| t.shown(version)) {
        return format!("update {s}");
    }
    match hint {
        Some(h) => format!("update {h}"),
        None => format!("update {} (version number {version})", version >> 16),
    }
}

/// Whether Homeport prepares this game at this version (`version`: the
/// update's version number, 0 without one; `build_id`: the main module's,
/// as hex, when known; `hint`: the version from the update's file name).
pub fn check(title_id: u64, version: u32, build_id: Option<&str>, hint: Option<&str>) -> Result<(), Refusal> {
    let known = is_supported(title_id) || (unreleased_allowed() && unreleased(title_id).is_some());
    let Some(t) = tested(title_id).filter(|_| known) else {
        return Err(Refusal::NotSupported { title_id });
    };
    let have = describe(title_id, version, hint);
    if !t.allowed().iter().any(|(n, _)| *n == version) {
        return Err(Refusal::WrongVersion { title_id, have });
    }
    if let (Some(found), Some((_, expected))) = (build_id, t.builds.iter().find(|(n, _)| *n == version)) {
        let found = found.to_ascii_uppercase();
        if !found.starts_with(expected) {
            return Err(Refusal::WrongBuild { title_id, have, found, expected });
        }
    }
    Ok(())
}

/// `check`, unless the developer override is set (`allow`).
pub fn gate(allow: bool, title_id: u64, version: u32, build_id: Option<&str>, hint: Option<&str>) -> Result<(), Refusal> {
    if allow { Ok(()) } else { check(title_id, version, build_id, hint) }
}

/// The versions a game needs, in words: "update 1.3.2", "1.0.0 (no
/// update) or update 1.3.2", "1.0.0 (no update), update 2.0.6 or update 3.0.3".
pub fn needs(t: &Tested) -> String {
    let parts: Vec<String> = t
        .allowed()
        .iter()
        .map(|(n, s)| if *n == 0 { "1.0.0 (no update)".to_owned() } else { format!("update {s}") })
        .collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        n => format!("{} or {}", parts[..n - 1].join(", "), parts[n - 1]),
    }
}

/// What to do about a wrong version, in words.
fn what_to_do(t: &Tested, have: &str) -> String {
    let updates: Vec<&str> = t.allowed().iter().filter(|(n, _)| *n != 0).map(|(_, s)| *s).collect();
    if have.starts_with("update ") {
        // Adding an older supported update can leave a newer selected update
        // in use, so tell the player to remove or replace the wrong one.
        return match updates.as_slice() {
            [] => format!("Remove the {have} file and press Prepare game again."),
            [u] if !t.base => format!("Replace the {have} file with the {u} update file and press Prepare game again."),
            [u] => format!("Remove the {have} file or replace it with the {u} update file and press Prepare game again."),
            _ => {
                let rec = t.update.map(|(_, s)| s).unwrap_or(updates[updates.len() - 1]);
                format!("Remove the {have} file or replace it with one of those update files (best: {rec}), and press Prepare game again.")
            }
        };
    }
    match (t.base, updates.as_slice()) {
        (true, []) => "Remove the update file and press Prepare game again.".to_owned(),
        (_, [u]) if !t.base => format!("Add the {u} update file and press Prepare game again."),
        (_, [u]) => format!("Add the {u} update file (or remove the update) and press Prepare game again."),
        (base, _) => {
            let rec = t.update.map(|(_, s)| s).unwrap_or(updates[updates.len() - 1]);
            if base {
                format!("Add one of those update files (best: {rec}), or remove the update, and press Prepare game again.")
            } else {
                format!("Add one of those update files (best: {rec}) and press Prepare game again.")
            }
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotSupported { title_id } => write!(
                f,
                "This game ({title_id:016X}) isn't supported by Homeport yet, so it can't be prepared. \
                 Every game needs its own work before it plays. \
                 Ask for it on our Discord (discord.gg/J3yEhxJBUa) in #game-requests, or give it a thumbs-up \
                 there if someone already has. #supported-games lists every game Homeport can prepare and \
                 the update each one needs."
            ),
            Refusal::WrongVersion { title_id, have } => {
                let t = tested(*title_id).expect("a supported game");
                let game = name(*title_id).unwrap_or("This game");
                let need = needs(t);
                let verb = if t.allowed().len() == 1 { "needs" } else { "needs one of" };
                write!(
                    f,
                    "{game} {verb} {need}; your files are {have}. {} \
                     #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs.",
                    what_to_do(t, have)
                )
            }
            Refusal::WrongBuild { title_id, have, found, expected } => {
                let game = name(*title_id).unwrap_or("This game");
                write!(
                    f,
                    "Your {game} files say {have}, but the game's code isn't the build Homeport supports \
                     (its build ID starts {}, Homeport's starts {}). The files may be damaged or changed: \
                     dump the game and its update from your console again and press Prepare game again.",
                    &found[..found.len().min(8)],
                    &expected[..expected.len().min(8)]
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIELD: u64 = 0x01008db008c2c000;
    const SWORD: u64 = 0x0100abf008968000;
    const ACNH: u64 = 0x01006f8002326000;
    const KIRBY: u64 = 0x01004d300c5ae000;
    const ARCEUS: u64 = 0x01001f5010dfa000;
    const FFR: u64 = 0x0100606026f12000;
    const LM3: u64 = 0x0100dca0064a6000;

    #[test]
    fn every_supported_game_has_versions() {
        for (id, name) in SUPPORTED {
            let tid = u64::from_str_radix(id, 16).unwrap();
            let t = tested(tid).unwrap_or_else(|| panic!("{name} has no entry in TESTED"));
            assert!(!t.allowed().is_empty(), "{name}");
            for (v, b) in t.builds {
                assert!(t.allowed().iter().any(|(n, _)| n == v), "{name}: build for a version not allowed");
                assert!(b.len() >= 32 && b.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()), "{name}: {b}");
            }
        }
        assert_eq!(TESTED.len(), SUPPORTED.len());
    }

    #[test]
    fn unsupported_games_are_refused() {
        // A game Homeport doesn't support.
        let s3 = 0x0100c3800049c000;
        assert_eq!(check(s3, 0, None, None), Err(Refusal::NotSupported { title_id: s3 }));
        let m = check(s3, 1507328, None, None).unwrap_err().to_string();
        assert!(m.contains("isn't supported") && m.contains("#game-requests") && m.contains("discord.gg/J3yEhxJBUa"), "{m}");
        assert!(!m.contains("#vote-next-game"));
        // A wrong version points to the list of updates.
        let w = Refusal::WrongVersion { title_id: TESTED[0].title_id, have: "update 9.9.9".into() }.to_string();
        assert!(w.ends_with("#supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."), "{w}");
        assert!(!m.contains(OVERRIDE));
        // The override lets it through.
        assert_eq!(gate(true, s3, 0, None, None), Ok(()));
    }

    #[test]
    fn the_right_version_passes() {
        assert_eq!(check(SWORD, 458752, None, None), Ok(()));
        assert_eq!(check(SWORD, 458752, Some("a3b75bcd3311385aeed67fbeeb79cbb7bf02f471000000000000000000000000"), None), Ok(()));
        assert_eq!(check(SHIELD, 0, None, None), Ok(()));
        assert_eq!(check(SHIELD, 458752, Some("A16802625E7826BF83B6F9708E475B912A9AB7DF000000"), None), Ok(()));
        assert_eq!(check(KIRBY, 0, None, None), Ok(()));
        // Smash needs its update.
        assert!(matches!(check(0x01006a800016e000, 0, None, None), Err(Refusal::WrongVersion { .. })));
        assert_eq!(check(0x01006a800016e000, 2031616, None, None), Ok(()));
    }

    #[test]
    fn final_fantasy_resonance_needs_its_1_0_1_update() {
        assert_eq!(name(FFR), Some("Final Fantasy Resonance"));
        assert_eq!(check(FFR, 65536, None, Some("1.0.1")), Ok(()));
        // The main module's build ID as the 1.0.1 update's NSO header has it.
        assert_eq!(check(FFR, 65536, Some("84e182f72ee1da4f477804bd05b54c1500000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(FFR, 65536, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        let m = check(FFR, 0, None, None).unwrap_err().to_string();
        assert_eq!(
            m,
            "Final Fantasy Resonance needs update 1.0.1; your files are 1.0.0 (no update). \
             Add the 1.0.1 update file and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
        assert_eq!(version_in_name("FINAL FANTASY RESONANCE [0100606026F12800][v65536][1.0.1][UPD].nsp").as_deref(), Some("1.0.1"));
    }

    #[test]
    fn luigis_mansion_3_needs_its_1_4_0_update() {
        assert_eq!(name(LM3), Some("Luigi's Mansion 3"));
        assert_eq!(check(LM3, 327680, None, Some("1.4.0")), Ok(()));
        // The main module's build ID as the 1.4.0 update's NSO header has it.
        assert_eq!(check(LM3, 327680, Some("79e5950ffa85acf63e28c9aec051eac27d6f7f8d000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(LM3, 327680, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(LM3, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn animal_crossing_takes_all_its_versions() {
        for v in [0, 1835008, 2228224] {
            assert_eq!(check(ACNH, v, None, None), Ok(()), "{v}");
        }
        let m = check(ACNH, 2097152, None, Some("3.0.1")).unwrap_err().to_string();
        assert_eq!(
            m,
            "Animal Crossing: New Horizons needs one of 1.0.0 (no update), update 2.0.6 or update 3.0.3; \
             your files are update 3.0.1. Remove the update 3.0.1 file or replace it with one of those update files (best: 3.0.3), \
             and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
    }

    #[test]
    fn a_wrong_version_names_both() {
        let m = check(ARCEUS, 0, None, None).unwrap_err().to_string();
        assert_eq!(
            m,
            "Pokémon Legends: Arceus needs update 1.1.1; your files are 1.0.0 (no update). \
             Add the 1.1.1 update file and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
        let m = check(ARCEUS, 327680, None, Some("1.2.0")).unwrap_err().to_string();
        assert_eq!(
            m,
            "Pokémon Legends: Arceus needs update 1.1.1; your files are update 1.2.0. \
             Replace the update 1.2.0 file with the 1.1.1 update file and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
        let m = check(ARCEUS, 327680, None, None).unwrap_err().to_string();
        assert!(m.contains("your files are update 5 (version number 327680). Replace the update 5 (version number 327680) file"), "{m}");
        let m = check(SHIELD, 393216, None, None).unwrap_err().to_string();
        assert!(m.contains("needs one of 1.0.0 (no update) or update 1.3.2;") && m.contains("or replace it with the 1.3.2 update file"), "{m}");
        let m = check(KIRBY, 131072, None, Some("1.2.0")).unwrap_err().to_string();
        assert!(m.contains("needs one of 1.0.0 (no update) or update 1.1.0; your files are update 1.2.0. Remove the update 1.2.0 file or replace it with the 1.1.0 update file"), "{m}");
        assert_eq!(gate(true, ARCEUS, 0, None, None), Ok(()));
    }

    #[test]
    fn another_build_of_the_right_version_is_refused() {
        // Scarlet's code under Violet's title: same version number.
        let e = check(0x01008f6008c5e000, 786432, Some("421C5411B487EB4D049DD065FEC9547773E8E598"), None).unwrap_err();
        assert!(matches!(e, Refusal::WrongBuild { .. }));
        assert!(e.to_string().contains("starts 421C5411, Homeport's starts 709BFD66"), "{e}");
        // Each of the pair passes with its own.
        assert_eq!(check(0x0100a3d008c5c000, 786432, Some("421c5411b487eb4d049dd065fec9547773e8e598"), None), Ok(()));
    }

    #[test]
    fn fire_emblem_three_houses_needs_its_1_2_0_update() {
        const FE3H: u64 = 0x010055d009f78000;
        assert_eq!(name(FE3H), Some("Fire Emblem: Three Houses"));
        assert_eq!(check(FE3H, 327680, None, Some("1.2.0")), Ok(()));
        // The main module's build ID as the 1.2.0 update's NSO header has it.
        assert_eq!(check(FE3H, 327680, Some("89048449ba238c8cf565518b83bf02d300000000"), None), Ok(()));
        assert!(matches!(check(FE3H, 327680, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(FE3H, 0, None, None), Err(Refusal::WrongVersion { .. })));
        assert_eq!(version_in_name("Fire Emblem Three Houses [010055D009F78800][v327680][1.2.0][UPD].nsp").as_deref(), Some("1.2.0"));
    }

    #[test]
    fn kirby_takes_the_game_and_its_1_1_0_update() {
        assert_eq!(name(KIRBY), Some("Kirby and the Forgotten Land"));
        assert_eq!(check(KIRBY, 0, None, None), Ok(()));
        assert_eq!(check(KIRBY, 65536, None, Some("1.1.0")), Ok(()));
        // The main module's build ID as each version's NSO header has it.
        assert_eq!(check(KIRBY, 0, Some("d9ba7db72ffafecd07f5f5535dec05734e59bce1000000000000000000000000"), None), Ok(()));
        assert_eq!(check(KIRBY, 65536, Some("a6ce40dc3aedb1becacd2f1ff4515307c7f2e630000000000000000000000000"), None), Ok(()));
        // Each version's code is its own: the other's build ID is refused.
        assert!(matches!(check(KIRBY, 65536, Some("D9BA7DB72FFAFECD07F5F5535DEC05734E59BCE1"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(KIRBY, 0, Some("A6CE40DC3AEDB1BECACD2F1FF4515307C7F2E630"), None), Err(Refusal::WrongBuild { .. })));
        assert_eq!(tested(KIRBY).unwrap().shown(0), Some("1.0.0"));
        assert_eq!(tested(KIRBY).unwrap().shown(65536), Some("1.1.0"));
        // The dump's name ("...[v65536][US][Update v1.1.0].nsp") gives no
        // hint (a "v" version isn't read); the table names 1.1.0.
        assert_eq!(describe(KIRBY, 65536, None), "update 1.1.0");
    }

    #[test]
    fn paper_mario_origami_king_takes_the_game_and_its_1_0_1_update() {
        const PMOK: u64 = 0x0100a3900c3e2000;
        assert_eq!(name(PMOK), Some("Paper Mario: The Origami King"));
        assert_eq!(check(PMOK, 0, None, None), Ok(()));
        assert_eq!(check(PMOK, 65536, None, Some("1.0.1")), Ok(()));
        // The main module's build ID as each version's NSO header has it.
        assert_eq!(check(PMOK, 0, Some("bdd6dc7da7a69290b443db41243319d6547c3d24000000000000000000000000"), None), Ok(()));
        assert_eq!(check(PMOK, 65536, Some("e74395f066fd8ccb51ec17b39b3da2c8cf520089000000000000000000000000"), None), Ok(()));
        // Each version's code is its own: the other's build ID is refused.
        assert!(matches!(check(PMOK, 65536, Some("BDD6DC7DA7A69290B443DB41243319D6547C3D24"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(PMOK, 0, Some("E74395F066FD8CCB51EC17B39B3DA2C8CF520089"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(PMOK, 131072, None, Some("1.0.2")), Err(Refusal::WrongVersion { .. })));
        assert_eq!(tested(PMOK).unwrap().shown(0), Some("1.0.0"));
        assert_eq!(tested(PMOK).unwrap().shown(65536), Some("1.0.1"));
        assert_eq!(version_in_name("Paper Mario™꞉ The Origami King [0100A3900C3E2800][v65536][1.0.1].nsp").as_deref(), Some("1.0.1"));
    }

    #[test]
    fn paper_mario_ttyd_takes_its_1_0_1_update() {
        const TTYD: u64 = 0x0100ecd018ebe000;
        assert_eq!(name(TTYD), Some("Paper Mario: The Thousand-Year Door"));
        assert_eq!(check(TTYD, 65536, None, Some("1.0.1")), Ok(()));
        // The main module's build ID as the 1.0.1 NSO header has it.
        assert_eq!(check(TTYD, 65536, Some("0effe4af1dec3a7966b934d4a7c3d2bf566a9c62000000000000000000000000"), None), Ok(()));
        // 1.0.0's code isn't 1.0.1's; the game alone isn't played yet.
        assert!(matches!(check(TTYD, 65536, Some("78F37BB55D015BE3B368EC22AF595455F1544DC1"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(TTYD, 0, None, None).is_err());
        assert!(matches!(check(TTYD, 131072, None, Some("1.0.2")), Err(Refusal::WrongVersion { .. })));
        assert_eq!(tested(TTYD).unwrap().shown(65536), Some("1.0.1"));
        assert_eq!(version_in_name("Paper Mario™꞉ The Thousand-Year Door [0100ECD018EBE800][v65536][1.0.1].nsp").as_deref(), Some("1.0.1"));
    }

    #[test]
    fn lets_go_pikachu_and_eevee_need_1_0_2_and_their_own_builds() {
        const PIKACHU: u64 = 0x010003f003a34000;
        const EEVEE: u64 = 0x0100187003a36000;
        assert_eq!(name(PIKACHU), Some("Pokémon: Let's Go, Pikachu!"));
        assert_eq!(check(PIKACHU, 131072, Some("C208DB6A4EF4361F28B8402BE0F7CD9A00000000"), None), Ok(()));
        assert_eq!(check(EEVEE, 131072, Some("5831EC64D6B696FD69E69505821B97B100000000"), None), Ok(()));
        // Each twin's build is its own: the other's main module is refused.
        assert!(matches!(check(EEVEE, 131072, Some("C208DB6A4EF4361F28B8402BE0F7CD9A00000000"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(PIKACHU, 0, None, None).is_err());
    }

    #[test]
    fn groove_coaster_future_performers_needs_1_0_15() {
        const GCFP: u64 = 0x01003f80212d8000;
        assert_eq!(name(GCFP), Some("Groove Coaster Future Performers"));
        assert_eq!(check(GCFP, 983040, None, Some("1.0.15")), Ok(()));
        assert_eq!(check(GCFP, 983040, Some("d467e8a4ee2a32fa204fd2a2d320519d0000000000000000"), None), Ok(()));
        assert!(matches!(check(GCFP, 983040, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(GCFP, 0, None, None).is_err());
    }

    #[test]
    fn groove_coaster_needs_its_1_0_21_or_1_0_22_update() {
        const GROOVE: u64 = 0x0100eb500d92e000;
        assert_eq!(name(GROOVE), Some("Groove Coaster: Wai Wai Party!!!!"));
        assert_eq!(check(GROOVE, 1376256, None, Some("1.0.21")), Ok(()));
        assert_eq!(check(GROOVE, 1441792, None, Some("1.0.22")), Ok(()));
        // The main module's build IDs as the updates' NSO headers have them.
        assert_eq!(check(GROOVE, 1376256, Some("5b9f3169f8c113b534f67636c01652fb6969d872000000000000000000000000"), None), Ok(()));
        assert_eq!(check(GROOVE, 1441792, Some("cfb78c2488245ff68dd4f34c498d708aaa48cb7e000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(GROOVE, 1376256, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        // Each update's build ID is only right for its own version.
        assert!(matches!(check(GROOVE, 1441792, Some("5B9F3169F8C113B534F67636C01652FB6969D872"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(GROOVE, 1310720, None, Some("1.0.20")), Err(Refusal::WrongVersion { .. })));
        assert_eq!(tested(GROOVE).unwrap().shown(1441792), Some("1.0.22"));
        let m = check(GROOVE, 0, None, None).unwrap_err().to_string();
        assert_eq!(
            m,
            "Groove Coaster: Wai Wai Party!!!! needs one of update 1.0.21 or update 1.0.22; your files are 1.0.0 (no update). \
             Add one of those update files (best: 1.0.22) and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
        // The dump's name puts the version number without a "v".
        assert_eq!(
            version_in_name("GROOVE COASTER WAI WAI PARTY!!!! [0100EB500D92E800][1376256][1.0.21][UPD].nsp").as_deref(),
            Some("1.0.21")
        );
    }

    #[test]
    fn super_mario_maker_2_needs_its_3_0_3_update() {
        const SMM2: u64 = 0x01009b90006dc000;
        assert_eq!(name(SMM2), Some("Super Mario Maker 2"));
        assert_eq!(check(SMM2, 458752, None, Some("3.0.3")), Ok(()));
        assert_eq!(check(SMM2, 458752, Some("C2DC405AC414C37C8B1C50219C7A0F0C0000000000000000"), None), Ok(()));
        assert!(matches!(check(SMM2, 458752, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(SMM2, 0, None, None).is_err());
    }

    #[test]
    fn theatrhythm_needs_its_1_0_5_update() {
        const TFBL: u64 = 0x010081b01777c000;
        assert_eq!(name(TFBL), Some("Theatrhythm Final Bar Line"));
        assert_eq!(check(TFBL, 327680, None, Some("1.0.5")), Ok(()));
        assert_eq!(check(TFBL, 327680, Some("5CC7A76ED820CF4C45AA7B935C79307F0000000000000000"), None), Ok(()));
        assert!(matches!(check(TFBL, 327680, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(TFBL, 0, None, None).is_err());
    }

    #[test]
    fn rhythm_heaven_groove_is_its_1_0_0() {
        const RHG: u64 = 0x0100d9f01d474000;
        assert_eq!(name(RHG), Some("Rhythm Heaven Groove"));
        assert_eq!(check(RHG, 0, None, None), Ok(()));
        assert_eq!(check(RHG, 0, Some("03FF4A3BEC96BDE3A2E37CE3AA4CAA0CAE8935A8000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(RHG, 0, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(RHG, 65536, None, None).is_err());
    }

    #[test]
    fn picross_s9_is_tested() {
        const T: u64 = 0x010021a0197ba000;
        assert_eq!(name(T), Some("Picross S9"));
        assert_eq!(check(T, 65536, None, Some("1.0.1")), Ok(()));
        assert_eq!(check(T, 65536, Some("B89166B276B4EA41AA2FB243172B7B940000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 65536, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s8_is_tested() {
        const T: u64 = 0x01002ce017d26000;
        assert_eq!(name(T), Some("Picross S8"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("8DC7537C47D3AC4F998A5231204D9C0B0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_s7_is_tested() {
        const T: u64 = 0x01009b2016104000;
        assert_eq!(name(T), Some("Picross S7"));
        assert_eq!(check(T, 131072, None, Some("1.2.0")), Ok(()));
        assert_eq!(check(T, 131072, Some("528B2E6D6D8A5C448471B84D4D54836F0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 131072, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s6_is_tested() {
        const T: u64 = 0x010025901432a000;
        assert_eq!(name(T), Some("Picross S6"));
        assert_eq!(check(T, 458752, None, Some("1.3.2")), Ok(()));
        assert_eq!(check(T, 458752, Some("326A52AB85E21B41BCC5ABAED43A90710000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 458752, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s5_is_tested() {
        const T: u64 = 0x0100ac30133ec000;
        assert_eq!(name(T), Some("Picross S5"));
        assert_eq!(check(T, 589824, None, Some("1.3.2")), Ok(()));
        assert_eq!(check(T, 589824, Some("8437B2F0AABA5C40AC8F3BE47070F8550000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 589824, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s4_is_tested() {
        const T: u64 = 0x0100c250115dc000;
        assert_eq!(name(T), Some("Picross S4"));
        assert_eq!(check(T, 655360, None, Some("1.4.2")), Ok(()));
        assert_eq!(check(T, 655360, Some("1D49A7937187F94C884C65B2A6A214FB0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 655360, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s3_is_tested() {
        const T: u64 = 0x010079200d330000;
        assert_eq!(name(T), Some("Picross S3"));
        assert_eq!(check(T, 720896, None, Some("1.5.3")), Ok(()));
        assert_eq!(check(T, 720896, Some("7B2A38A86026464C8B4D4D3FFEE0AABC0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 720896, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s2_is_tested() {
        const T: u64 = 0x0100c9600a88e000;
        assert_eq!(name(T), Some("Picross S2"));
        assert_eq!(check(T, 524288, None, Some("1.5.3")), Ok(()));
        assert_eq!(check(T, 524288, Some("41F118C8371C79478EE2CDF9EA5038FF0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 524288, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_s1_is_tested() {
        const T: u64 = 0x0100ba0003eea000;
        assert_eq!(name(T), Some("Picross S"));
        assert_eq!(check(T, 589824, None, Some("1.6.2")), Ok(()));
        assert_eq!(check(T, 589824, Some("3B86BA97F214EA43929E3A4A0947BF1B0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 589824, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_namco_is_tested() {
        const T: u64 = 0x010015101def8000;
        assert_eq!(name(T), Some("Picross S NAMCO legendary edition"));
        assert_eq!(check(T, 131072, None, Some("1.0.2")), Ok(()));
        assert_eq!(check(T, 131072, Some("B67A696A58FF1FAA912BF917AD5E48140000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 131072, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_konami_is_tested() {
        const T: u64 = 0x0100d730260e4000;
        assert_eq!(name(T), Some("Picross S KONAMI ANTIQUES edition"));
        assert_eq!(check(T, 65536, None, Some("1.0.1")), Ok(()));
        assert_eq!(check(T, 65536, Some("1BC38E7887E51D67C7FC3FD8769079EA0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 65536, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_dora_is_tested() {
        const T: u64 = 0x01002b901fa74000;
        assert_eq!(name(T), Some("Picross S Doraemon & F Characters Edition"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("EDF8578A6CC16A6185679A63960314BD0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_climax_is_tested() {
        const T: u64 = 0x01006e8027dae000;
        assert_eq!(name(T), Some("Picross S CLIMAX"));
        assert_eq!(check(T, 65536, None, Some("1.0.1")), Ok(()));
        assert_eq!(check(T, 65536, Some("656F17F35EB0EE08065A2B946EC139630000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 65536, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_logiart_is_tested() {
        const T: u64 = 0x010061501e5c4000;
        assert_eq!(name(T), Some("Picross -LogiartGrimoire-"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("E466B5D8C7E46995BFCEB4E0429304250000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_capcom_is_tested() {
        const T: u64 = 0x01009ad023f90000;
        assert_eq!(name(T), Some("Picross S CAPCOM CLASSICS edition"));
        assert_eq!(check(T, 196608, None, Some("1.0.3")), Ok(()));
        assert_eq!(check(T, 196608, Some("F1D6626D46BA5D08AF0849EB1DF96B8E0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 196608, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_snk_is_tested() {
        const T: u64 = 0x0100122023706000;
        assert_eq!(name(T), Some("Picross S SNK CLASSICS & NEOGEO edition"));
        assert_eq!(check(T, 196608, None, Some("1.0.3")), Ok(()));
        assert_eq!(check(T, 196608, Some("423396DFE9C6BB0E5981B330BEBB0FFE0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 196608, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_kemono_is_tested() {
        const T: u64 = 0x01004b100bda2000;
        assert_eq!(name(T), Some("Kemono Friends Picross"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("B3A956031CEE684B8A4DF42874CB3E000000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_nazarick_is_tested() {
        const T: u64 = 0x010012100e8dc000;
        assert_eq!(name(T), Some("Picross Lord of the Nazarick"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("2424ACA935DD5F4188D5BAFB92A835040000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_picbits_is_tested() {
        const T: u64 = 0x0100f08018840000;
        assert_eq!(name(T), Some("Picross X: Picbits vs Uzboross"));
        assert_eq!(check(T, 131072, None, Some("1.1.0")), Ok(()));
        assert_eq!(check(T, 131072, Some("4F0F49E2051B074B56FB00D7A596A5920000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 131072, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_raden_is_tested() {
        const T: u64 = 0x01003d2020aba000;
        assert_eq!(name(T), Some("Picross: Juufuutei Raden's Guide for Pixel Museum"));
        assert_eq!(check(T, 458752, None, Some("1.1.1")), Ok(()));
        assert_eq!(check(T, 458752, Some("03593D1E49EBF42A167ED7015BB332430000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 458752, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn picross_shield_is_tested() {
        const T: u64 = 0x01004c602018a000;
        assert_eq!(name(T), Some("PICROSS Records of The Shield Hero"));
        assert_eq!(check(T, 0, None, None), Ok(()));
        assert_eq!(check(T, 0, Some("4252758DF60A9ACB4B226962E97E26E60000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 65536, None, None).is_err());
    }

    #[test]
    fn picross_genesis_is_tested() {
        const T: u64 = 0x010089701567a000;
        assert_eq!(name(T), Some("Picross S GENESIS & Master System edition"));
        assert_eq!(check(T, 65536, None, Some("1.1.0")), Ok(()));
        assert_eq!(check(T, 65536, Some("3F6E693178118A4D9996A45CDC289A7A0000000000000000"), None), Ok(()));
        assert!(matches!(check(T, 65536, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(T, 0, None, None).is_err());
    }

    #[test]
    fn fire_emblem_engage_is_its_1_0_0() {
        const FEE: u64 = 0x0100a6301214e000;
        assert_eq!(name(FEE), Some("Fire Emblem Engage"));
        assert_eq!(check(FEE, 0, None, None), Ok(()));
        assert_eq!(check(FEE, 0, Some("E7E1382D5EB931B0D4BDA894B707AC920000000000000000"), None), Ok(()));
        assert!(matches!(check(FEE, 0, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(FEE, 131072, None, None).is_err());
    }

    #[test]
    fn monster_hunter_generations_ultimate_needs_its_1_4_0_update() {
        const MHGU: u64 = 0x0100770008dd8000;
        assert_eq!(name(MHGU), Some("Monster Hunter Generations Ultimate"));
        assert_eq!(check(MHGU, 262144, None, Some("1.4.0")), Ok(()));
        assert_eq!(check(MHGU, 262144, Some("FB08F1D20FD1204FE7070672777F869B0000000000000000"), None), Ok(()));
        assert!(matches!(check(MHGU, 262144, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(MHGU, 0, None, None).is_err());
    }

    #[test]
    fn dqm_withered_world_needs_its_1_0_1_update() {
        const DQM: u64 = 0x01000f1021fb0000;
        assert_eq!(name(DQM), Some("Dragon Quest Monsters: The Withered World"));
        assert_eq!(check(DQM, 65536, None, Some("1.0.1")), Ok(()));
        assert_eq!(check(DQM, 65536, Some("0AB1F8E1ADFA54161A7E80B8C69FEABB0000000000000000"), None), Ok(()));
        assert!(matches!(check(DQM, 65536, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(DQM, 0, None, None).is_err());
    }

    #[test]
    fn dkc_tropical_freeze_needs_its_1_0_2_update() {
        const DKC: u64 = 0x0100c1f0051b6000;
        assert_eq!(name(DKC), Some("Donkey Kong Country: Tropical Freeze"));
        assert_eq!(check(DKC, 131072, None, Some("1.0.2")), Ok(()));
        assert_eq!(check(DKC, 131072, Some("F48BD40D89B529C114F17C7909FE6AA400000000"), None), Ok(()));
        assert!(matches!(check(DKC, 131072, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(DKC, 0, None, None).is_err());
    }

    #[test]
    fn dragon_ball_fighterz_needs_its_1_50_update() {
        const DBFZ: u64 = 0x0100a250097f0000;
        assert_eq!(name(DBFZ), Some("Dragon Ball FighterZ"));
        assert_eq!(check(DBFZ, 1703936, None, Some("1.50")), Ok(()));
        assert_eq!(check(DBFZ, 1703936, Some("39ADB54619956C8E93D3A37777F32ECE0000000000000000"), None), Ok(()));
        assert!(matches!(check(DBFZ, 1703936, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(DBFZ, 0, None, None).is_err());
    }

    #[test]
    fn metroid_prime_remastered_plays_without_an_update() {
        const MPR: u64 = 0x010012101468c000;
        assert_eq!(name(MPR), Some("Metroid Prime Remastered"));
        assert_eq!(check(MPR, 0, None, None), Ok(()));
        assert_eq!(check(MPR, 0, Some("67C9CA1428222752F951021464A7B3597EB98FEC000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(MPR, 0, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
    }

    #[test]
    fn fast_furious_arcade_needs_its_v131072_update() {
        const FFA: u64 = 0x0100c9c022fc2000;
        assert_eq!(name(FFA), Some("Fast & Furious: Arcade Edition"));
        assert_eq!(check(FFA, 131072, None, Some("1.908")), Ok(()));
        assert_eq!(check(FFA, 131072, Some("9D2BAA0D7724129680EA4455042387CE0000000000000000"), None), Ok(()));
        assert!(matches!(check(FFA, 131072, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(FFA, 0, None, None).is_err());
    }

    #[test]
    fn golf_story_needs_its_1_0_1_update() {
        const GOLF: u64 = 0x010015e00a1f8000;
        assert_eq!(name(GOLF), Some("Golf Story"));
        assert_eq!(check(GOLF, 65536, None, Some("1.0.1")), Ok(()));
        assert_eq!(check(GOLF, 65536, Some("0F109066E62B8A469E88DBB785D649FC0000000000000000"), None), Ok(()));
        assert!(matches!(check(GOLF, 65536, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(GOLF, 0, None, None).is_err());
    }

    #[test]
    fn sports_story_needs_its_1_0_5_update() {
        const SPORTS: u64 = 0x010025b0100d0000;
        assert_eq!(name(SPORTS), Some("Sports Story"));
        assert_eq!(check(SPORTS, 327680, None, Some("1.0.5")), Ok(()));
        // The main module's build ID as the 1.0.5 update's NSO header has it.
        assert_eq!(check(SPORTS, 327680, Some("49a60b9fb8a62bf3e75e91325e8df74500000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(SPORTS, 327680, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(SPORTS, 0, None, None).is_err());
    }

    #[test]
    fn super_mario_rpg_needs_its_1_0_1_update() {
        const SMRPG: u64 = 0x0100bc0018138000;
        assert_eq!(name(SMRPG), Some("Super Mario RPG"));
        assert_eq!(check(SMRPG, 65536, None, Some("1.0.1")), Ok(()));
        // The main module's build ID as the 1.0.1 update's NSO header has it.
        assert_eq!(check(SMRPG, 65536, Some("97f9664cfb2721546954cdeb3b303a4c00000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(SMRPG, 65536, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(SMRPG, 0, None, None).is_err());
    }

    #[test]
    fn mario_kart_8_deluxe_needs_its_4_0_1_update() {
        const MK8D: u64 = 0x0100152000022000;
        assert_eq!(name(MK8D), Some("Mario Kart 8 Deluxe"));
        assert_eq!(check(MK8D, 1507328, None, Some("4.0.1")), Ok(()));
        // The main module's build ID as the 4.0.1 update's NSO header has it.
        assert_eq!(check(MK8D, 1507328, Some("158c0c7399aabd7bf83795c2ef3484c700000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(MK8D, 1507328, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        let m = check(MK8D, 0, None, None).unwrap_err().to_string();
        assert_eq!(
            m,
            "Mario Kart 8 Deluxe needs update 4.0.1; your files are 1.0.0 (no update). \
             Add the 4.0.1 update file and press Prepare game again. \
             #supported-games on our Discord (discord.gg/J3yEhxJBUa) lists the update each game needs."
        );
        assert_eq!(tested(MK8D).unwrap().dlc, &[(0x0100152000023001, "Booster Course Pass")]);
    }

    #[test]
    fn skyward_sword_hd_needs_its_1_0_1_update() {
        const SSHD: u64 = 0x01002da013484000;
        assert_eq!(name(SSHD), Some("The Legend of Zelda: Skyward Sword HD"));
        assert_eq!(check(SSHD, 65536, None, Some("1.0.1")), Ok(()));
        // The main module's build ID as the 1.0.1 update's NSO header has it.
        assert_eq!(check(SSHD, 65536, Some("5441af3c89f97e1d25a8ccf14c742bf82336d8a8000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(SSHD, 65536, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(SSHD, 0, None, None).is_err());
        assert_eq!(
            version_in_name("The Legend of Zelda Skyward Sword HD [01002DA013484800][v65536][1.0.1].nsp").as_deref(),
            Some("1.0.1")
        );
    }

    #[test]
    fn mario_strikers_needs_its_1_3_2_update() {
        const STRIKERS: u64 = 0x010019401051c000;
        assert_eq!(name(STRIKERS), Some("Mario Strikers: Battle League"));
        assert_eq!(check(STRIKERS, 393216, None, Some("1.3.2")), Ok(()));
        // The main module's build ID as the 1.3.2 update's NSO header has it.
        assert_eq!(check(STRIKERS, 393216, Some("2e90f0815b1f92a1cbf013b3f4d358f41d729f4e000000000000000000000000"), None), Ok(()));
        // The base game's (1.0.0) is another build.
        assert!(matches!(check(STRIKERS, 393216, Some("DFBC95E3F21EE63250792C41C3B6E8FDA374D99C"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(STRIKERS, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn tomodachi_life_needs_its_1_0_4_update() {
        const TOMODACHI: u64 = 0x010051f0207b2000;
        assert_eq!(name(TOMODACHI), Some("Tomodachi Life: Living the Dream"));
        assert_eq!(check(TOMODACHI, 262144, None, Some("1.0.4")), Ok(()));
        // The main module's build ID as the 1.0.4 update's NSO header has it.
        assert_eq!(check(TOMODACHI, 262144, Some("b39fef373fb12154385d012aab3bc99ef2944470000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(TOMODACHI, 262144, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(TOMODACHI, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn kingdom_hearts_hd_1_5_2_5_is_the_game_without_updates() {
        const KH: u64 = 0x010090c022978000;
        assert_eq!(name(KH), Some("Kingdom Hearts HD 1.5+2.5 ReMIX"));
        assert_eq!(check(KH, 0, None, None), Ok(()));
        // The launcher's build ID as its NSO header has it.
        assert_eq!(check(KH, 0, Some("95cb70f6ac62647258336dfebdea37427f933995000000000000000000000000"), None), Ok(()));
        // Kingdom Hearts Final Mix's (program 1) is another module: checked
        // by the title only (swrc extract), never against this build.
        assert!(matches!(check(KH, 0, Some("BADF2FAF580B712464365C4D529D92C9D9511A9B"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(KH, 65536, None, None), Err(Refusal::WrongVersion { .. })));
        // The programs after the launcher aren't titles of their own.
        assert!(!is_supported(KH + 1));
    }

    #[test]
    fn bayonetta_needs_its_1_1_update() {
        const BAYONETTA: u64 = 0x010076f0049a2000;
        assert_eq!(name(BAYONETTA), Some("Bayonetta"));
        assert_eq!(check(BAYONETTA, 65536, None, Some("1.1")), Ok(()));
        // The main module's build ID as the update's NSO header has it.
        assert_eq!(check(BAYONETTA, 65536, Some("1f4a4708615f76f7cad4f12b5c41780600000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(BAYONETTA, 0, None, None), Err(Refusal::WrongVersion { .. })));
        assert_eq!(
            version_in_name("Bayonetta™ [010076F0049A2800][v65536][1.1].nsp").as_deref(),
            Some("1.1")
        );
    }

    #[test]
    fn bayonetta_2_needs_its_1_2_update() {
        const BAYONETTA_2: u64 = 0x01007960049a0000;
        assert_eq!(name(BAYONETTA_2), Some("Bayonetta 2"));
        assert_eq!(check(BAYONETTA_2, 131072, None, Some("1.2")), Ok(()));
        // The main module's build ID as the update's NSO header has it.
        assert_eq!(check(BAYONETTA_2, 131072, Some("f19b2e01e1794f933a9720c1404bb6f600000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(BAYONETTA_2, 0, None, None), Err(Refusal::WrongVersion { .. })));
        assert_eq!(
            version_in_name("Bayonetta™ 2 [01007960049A0800][v131072][1.2].nsp").as_deref(),
            Some("1.2")
        );
    }

    #[test]
    fn a_refusal_is_one_line_of_fixed_words() {
        const BAYONETTA_3: u64 = 0x01004a4010fea000;
        let r = check(BAYONETTA_3, 0, None, None).unwrap_err();
        let line = refusal_line(&r, BAYONETTA_3, 0);
        assert_eq!(line, "Version check: missing update, title 01004a4010fea000, version 0");
        assert_eq!(read_refusal_line(&format!("── Disk space ──\n{line}\nerror: Bayonetta 3 needs update 1.2.0\n")), Some(("missing update", BAYONETTA_3, 0)));
        let r = check(BAYONETTA_3, 65536, None, None).unwrap_err();
        assert_eq!(read_refusal_line(&refusal_line(&r, BAYONETTA_3, 65536)), Some(("wrong update", BAYONETTA_3, 65536)));
        let r = check(BAYONETTA_3, 131072, Some("F19B2E01E1794F933A9720C1404BB6F600000000"), None).unwrap_err();
        assert_eq!(r.word(131072), "wrong build");
        assert_eq!(check(0x0100_dead_beef_0000, 7, None, None).unwrap_err().word(7), "not supported");
        for bad in ["Version check: surprise, title 01004a4010fea000, version 0", "Version check: wrong update, title zz, version 1", "Version check: wrong update, title 01004a4010fea000, version 1, more", "nothing"] {
            assert_eq!(read_refusal_line(bad), None, "{bad}");
            assert_eq!(read_passed_line(bad), None, "{bad}");
        }
    }

    /// A version check that let the game through says so, and isn't read
    /// as a refusal (nor a refusal as a pass).
    #[test]
    fn a_passed_check_is_one_line_too() {
        const SMRPG: u64 = 0x0100bc0018138000;
        let line = passed_line(SMRPG, 65536);
        assert_eq!(line, "Version check: passed, title 0100bc0018138000, version 65536");
        let log = format!("── Disk space ──\n{line}\n── Extract ──\n{line}\nerror: the dump is damaged\n");
        assert_eq!(read_passed_line(&log), Some((SMRPG, 65536)));
        assert_eq!(read_refusal_line(&log), None);
        let refused = refusal_line(&check(SMRPG, 0, None, None).unwrap_err(), SMRPG, 0);
        assert_eq!(read_passed_line(&refused), None);
        assert_eq!(read_refusal_line(&format!("{refused}\n{line}")), Some(("missing update", SMRPG, 0)));
    }

    #[test]
    fn bayonetta_3_needs_its_1_2_update() {
        const BAYONETTA_3: u64 = 0x01004a4010fea000;
        assert_eq!(name(BAYONETTA_3), Some("Bayonetta 3"));
        assert_eq!(check(BAYONETTA_3, 131072, None, Some("1.2.0")), Ok(()));
        // The main module's build ID as the update's NSO header has it.
        assert_eq!(check(BAYONETTA_3, 131072, Some("b47cc79b88b7091ea514b2b725c50ae01c6f00df000000000000000000000000"), None), Ok(()));
        // Another build under the same number, the game alone, the update before.
        assert!(matches!(check(BAYONETTA_3, 131072, Some("F19B2E01E1794F933A9720C1404BB6F600000000"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(BAYONETTA_3, 0, None, None), Err(Refusal::WrongVersion { .. })));
        assert!(matches!(check(BAYONETTA_3, 65536, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn mario_and_luigi_brothership_is_the_game_without_updates() {
        const ML: u64 = 0x01006d0017f7a000;
        assert_eq!(name(ML), Some("Mario & Luigi: Brothership"));
        assert_eq!(check(ML, 0, None, None), Ok(()));
        // The main module's build ID as the game's NSO header has it.
        assert_eq!(check(ML, 0, Some("59874c9b530095ace0298b938d8e5ea700000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(ML, 0, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(ML, 65536, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn pikmin_4_needs_its_2_0_1_update() {
        const PIKMIN: u64 = 0x0100b7c00933a000;
        assert_eq!(name(PIKMIN), Some("Pikmin 4"));
        assert_eq!(check(PIKMIN, 393216, None, Some("2.0.1")), Ok(()));
        assert_eq!(check(PIKMIN, 393216, Some("68da496f6fa84150b423f13c6c426e7f00000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(PIKMIN, 393216, Some("0123456789ABCDEF0123456789ABCDEF"), None), Err(Refusal::WrongBuild { .. })));
        // 2.0.0 (the first version brought up) and the base game alone are refused.
        assert!(matches!(check(PIKMIN, 327680, None, None), Err(Refusal::WrongVersion { .. })));
        assert!(matches!(check(PIKMIN, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn super_mario_bros_wonder_needs_its_1_2_1_update() {
        const WONDER: u64 = 0x010015100b514000;
        assert_eq!(name(WONDER), Some("Super Mario Bros. Wonder"));
        assert_eq!(check(WONDER, 327680, None, Some("1.2.1")), Ok(()));
        // The main module's build ID as 1.2.1's NSO header has it.
        assert_eq!(check(WONDER, 327680, Some("ff773e90972d544eb79406eaa65396d53c43efb9000000000000000000000000"), None), Ok(()));
        // 1.0.0's code (another build) and the base game alone are refused.
        assert!(matches!(check(WONDER, 327680, Some("CD6E42AEE7934F4D8393CD43893AE25EDC83D338"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(WONDER, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn shining_pearl_takes_1_3_0_or_1_1_1() {
        const SP: u64 = 0x010018e011d92000;
        assert_eq!(name(SP), Some("Pokémon Shining Pearl"));
        assert_eq!(check(SP, 196608, None, Some("1.3.0")), Ok(()));
        assert_eq!(check(SP, 131072, None, Some("1.1.1")), Ok(()));
        // The main module's build IDs as the updates' NSO headers have them.
        assert_eq!(check(SP, 196608, Some("5d3a3b56321ffd4cb5b5aedc62550afb00000000000000000000000000000000"), None), Ok(()));
        assert_eq!(check(SP, 131072, Some("3c70cae153df0b4f8a7b24c60fd8d0e700000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(SP, 196608, Some("3C70CAE153DF0B4F8A7B24C60FD8D0E7"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(SP, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn brilliant_diamond_takes_1_3_0_its_own_build() {
        const BD: u64 = 0x0100000011d90000;
        assert_eq!(name(BD), Some("Pokémon Brilliant Diamond"));
        assert_eq!(check(BD, 393216, None, Some("1.3.0")), Ok(()));
        // The main module's build ID as the update's NSO header has it.
        assert_eq!(check(BD, 393216, Some("94ceae325c205c4b9d6f7235552f28fd00000000000000000000000000000000"), None), Ok(()));
        // Shining Pearl's 1.3.0 code is another build.
        assert!(matches!(check(BD, 393216, Some("5D3A3B56321FFD4CB5B5AEDC62550AFB"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(BD, 196608, None, None), Err(Refusal::WrongVersion { .. })));
        assert!(matches!(check(BD, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn firered_and_leafgreen_take_each_titles_own_build() {
        const FR_EN: u64 = 0x0100554023408000;
        const LG_JA: u64 = 0x0100f1e0233fa000;
        for id in FIRERED_LEAFGREEN {
            assert!(is_supported(u64::from_str_radix(id, 16).unwrap()), "{id}");
        }
        assert_eq!(name(FR_EN), Some("Pokémon FireRed (English)"));
        assert_eq!(check(FR_EN, 0, Some("6a339fe6032f5ecd91685850803c6eea146a9539000000000000000000000000"), None), Ok(()));
        assert_eq!(check(LG_JA, 0, Some("649312BB01B5B6575D1C2AE4F9A1D0107099B577"), None), Ok(()));
        // Another language's program, same addresses but for its text.
        assert!(matches!(check(FR_EN, 0, Some("A8DD9BCC29745AE5BE9635A11A42DCBD90071181"), None), Err(Refusal::WrongBuild { .. })));
        assert!(matches!(check(FR_EN, 65536, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn rescue_team_dx_takes_1_0_2() {
        const PMD: u64 = 0x01003d200baa2000;
        assert_eq!(name(PMD), Some("Pokémon Mystery Dungeon: Rescue Team DX"));
        assert_eq!(check(PMD, 131072, None, Some("1.0.2")), Ok(()));
        assert_eq!(check(PMD, 131072, Some("3ab632dee82d59448599b2291f30994a00000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(PMD, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn unreleased_games_are_refused_like_unsupported_ones() {
        // Not in the list players see.
        for (_, t) in UNRELEASED {
            assert!(!is_supported(t.title_id));
            assert!(TESTED.iter().all(|x| x.title_id != t.title_id));
        }
    }

    #[test]
    fn xenoblade_3_takes_3_0_0_with_its_expansion_pass() {
        let xc3 = 0x010074f013262000;
        let build = Some("53C172986A67666338092FDE550DC058633EF211");
        assert!(is_supported(xc3));
        assert_eq!(name(xc3), Some("Xenoblade Chronicles 3"));
        assert_eq!(check(xc3, 786432, build, None), Ok(()));
        assert!(matches!(check(xc3, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn xenoblade_2_takes_3_0_1() {
        let xc2 = 0x0100e95004038000;
        let build = Some("4F5C96E2D97F45AC288BC67613EBEF0A");
        assert!(is_supported(xc2));
        assert_eq!(name(xc2), Some("Xenoblade Chronicles 2"));
        assert_eq!(check(xc2, 1114112, build, None), Ok(()));
        assert!(matches!(check(xc2, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn tokyo_mirage_sessions_is_32_bit_base_only() {
        let tms = 0x0100a9400c9c2000;
        let build = Some("33463E11899166BB7AE62BF8574B571D37F90593");
        assert_eq!(name(tms), Some("Tokyo Mirage Sessions #FE Encore"));
        assert_eq!(check(tms, 0, build, None), Ok(()));
        assert!(matches!(check(tms, 65536, build, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn super_mario_galaxy_1_and_2_need_1_3_1() {
        for (id, build) in [(0x010099c022b96000, "9D08CADCBCC1CEA428381745291F8BC2B0B13F4E"), (0x0100fd8022daa000, "7FF9F6FE1D509C76153E927E2A6CF8CCC9C4F6C2")] {
            assert!(is_supported(id));
            assert_eq!(check(id, 327680, Some(build), Some("1.3.1")), Ok(()));
            assert!(matches!(check(id, 0, None, None), Err(Refusal::WrongVersion { .. })));
        }
        assert_eq!(name(0x010099c022b96000), Some("Super Mario Galaxy"));
        assert_eq!(name(0x0100fd8022daa000), Some("Super Mario Galaxy 2"));
    }

    #[test]
    fn tears_of_the_kingdom_needs_1_5_0() {
        let totk = 0x0100f2c0115b6000;
        let build = Some("E14FEFF36CC9362C59B5C36D4D51FCC95343AAEB");
        assert_eq!(name(totk), Some("The Legend of Zelda: Tears of the Kingdom"));
        assert_eq!(check(totk, 786432, build, None), Ok(()));
        assert!(matches!(check(totk, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn kirbys_return_to_dream_land_deluxe_is_base_only() {
        let kirby = 0x01006b601380e000;
        let build = Some("FA24EA3C3A512C072A2062556C9C9692B3E6ACE1");
        assert_eq!(name(kirby), Some("Kirby's Return to Dream Land Deluxe"));
        assert_eq!(check(kirby, 0, build, None), Ok(()));
        assert!(matches!(check(kirby, 65536, build, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn ultra_street_fighter_ii_needs_its_update() {
        const USF2: u64 = 0x01007330027ee000;
        assert_eq!(name(USF2), Some("Ultra Street Fighter II: The Final Challengers"));
        assert_eq!(check(USF2, 131072, None, Some("1.1.1")), Ok(()));
        assert_eq!(check(USF2, 131072, Some("8726F5E816B001B2AF588DF35996C4C000000000000000000000000000000000"), None), Ok(()));
        assert!(matches!(check(USF2, 131072, Some("0123456789ABCDEF0123456789ABCDEF01234567"), None), Err(Refusal::WrongBuild { .. })));
        assert!(check(USF2, 0, None, None).is_err());
    }

    #[test]
    fn super_mario_3d_all_stars_needs_1_1_4() {
        const ALL_STARS: u64 = 0x010049900f546000;
        assert!(is_supported(ALL_STARS));
        assert_eq!(name(ALL_STARS), Some("Super Mario 3D All-Stars"));
        assert_eq!(check(ALL_STARS, 393216, Some("7F54BCFB4062DCD911EEBC66BD07832492042D81"), Some("1.1.4")), Ok(()));
        assert!(matches!(check(ALL_STARS, 0, None, None), Err(Refusal::WrongVersion { .. })));
    }

    #[test]
    fn versions_from_file_names() {
        assert_eq!(version_in_name("Pokémon Legends Arceus [01001F5010DFA800][v262144][1.1.1][UPD].nsp").as_deref(), Some("1.1.1"));
        assert_eq!(version_in_name("Animal Crossing New Horizons[3.0.1].nsp").as_deref(), Some("3.0.1"));
        assert_eq!(version_in_name("Super Mario Odyssey [0100000000010800][v1.3.0][v262144].nsp"), None);
        assert_eq!(version_in_name("Game [0100ABCD12345000][v0].nsp"), None);
    }
}
