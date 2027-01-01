// Made by tools/discord_art.py from GameTDB's title list: don't edit by
// hand, run it again (a new supported game, a better picture).

/// Title id -> the picture Discord shows while it plays (box art).
pub const ART: &[(u64, &str)] = &[
    (0x01008db008c2c000, "https://art.gametdb.com/switch/coverM/US/ALZBA.jpg"), // Pokémon Shield
    (0x01006f8002326000, "https://art.gametdb.com/switch/coverM/US/ACBAA.jpg"), // Animal Crossing: New Horizons
    (0x01006bb00c6f0000, "https://art.gametdb.com/switch/coverM/US/AR3NA.jpg"), // The Legend of Zelda: Link's Awakening
    (0x0100000000010000, "https://art.gametdb.com/switch/coverM/US/AAACA.jpg"), // Super Mario Odyssey
    (0x01006a800016e000, "https://art.gametdb.com/switch/coverM/US/AAABA.jpg"), // Super Smash Bros. Ultimate
    (0x0100abf008968000, "https://art.gametdb.com/switch/coverM/US/ALZAA.jpg"), // Pokémon Sword
    (0x0100a3d008c5c000, "https://art.gametdb.com/switch/coverM/US/ALZXA.jpg"), // Pokémon Scarlet
    (0x01008f6008c5e000, "https://art.gametdb.com/switch/coverM/US/ALZYA.jpg"), // Pokémon Violet
    (0x01004d300c5ae000, "https://art.gametdb.com/switch/coverM/US/ARZGA.jpg"), // Kirby and the Forgotten Land
    (0x010028600ebda000, "https://art.gametdb.com/switch/coverM/US/AUZPA.jpg"), // Super Mario 3D World + Bowser's Fury
    (0x01008cf01baac000, "https://art.gametdb.com/switch/coverM/US/BDGEA.jpg"), // The Legend of Zelda: Echoes of Wisdom
    (0x0100bde00862a000, "https://art.gametdb.com/switch/coverM/US/ALERA.jpg"), // Mario Tennis Aces
    (0x0100c9c00e25c000, "https://art.gametdb.com/switch/coverM/US/AT9HA.jpg"), // Mario Golf: Super Rush
    (0x01007ef00011e000, "https://art.gametdb.com/switch/coverM/US/AAAAA.jpg"), // The Legend of Zelda: Breath of the Wild
    (0x010093801237c000, "https://art.gametdb.com/switch/coverM/US/AYL8A.jpg"), // Metroid Dread
    (0x010069401adb8000, "https://art.gametdb.com/switch/coverM/US/BACCC.jpg"), // Unicorn Overlord
    (0x01001f5010dfa000, "https://art.gametdb.com/switch/coverM/US/AW7KA.jpg"), // Pokémon Legends: Arceus
    (0x0100c3601518c000, "https://art.gametdb.com/switch/coverM/US/A4QXA.jpg"), // Sid Meier's Civilization VII
    (0x0100606026f12000, "https://art.gametdb.com/switch/coverM/US/BUCVA.jpg"), // Final Fantasy Resonance
    (0x0100dca0064a6000, "https://art.gametdb.com/switch/coverM/US/AG3JA.jpg"), // Luigi's Mansion 3
    (0x010055d009f78000, "https://art.gametdb.com/switch/coverM/US/ANVYA.jpg"), // Fire Emblem: Three Houses
    (0x0100a6301214e000, "https://art.gametdb.com/switch/coverM/US/AYFNA.jpg"), // Fire Emblem Engage
    (0x0100a3900c3e2000, "https://art.gametdb.com/switch/coverM/US/ARUUA.jpg"), // Paper Mario: The Origami King
    (0x0100ecd018ebe000, "https://art.gametdb.com/switch/coverM/US/A9QDA.jpg"), // Paper Mario: The Thousand-Year Door
    (0x0100eb500d92e000, "https://art.gametdb.com/switch/coverM/US/ATXBA.jpg"), // Groove Coaster: Wai Wai Party!!!!
    (0x01003f80212d8000, "https://art.gametdb.com/switch/coverM/US/BMFJA.jpg"), // Groove Coaster Future Performers
    (0x01002da013484000, "https://art.gametdb.com/switch/coverM/US/AZ89A.jpg"), // The Legend of Zelda: Skyward Sword HD
    (0x0100152000022000, "https://art.gametdb.com/switch/coverM/US/AABPA.jpg"), // Mario Kart 8 Deluxe
    (0x010090c022978000, "https://art.gametdb.com/switch/coverM/US/BN3UB.jpg"), // Kingdom Hearts HD 1.5+2.5 ReMIX
    (0x010076f0049a2000, "https://art.gametdb.com/switch/coverM/US/AE99A.jpg"), // Bayonetta
    (0x0100f43008c44000, "https://art.gametdb.com/switch/coverM/US/ALZLA.jpg"), // Pokémon Legends: Z-A
    (0x010025b0100d0000, "https://art.gametdb.com/switch/coverM/US/AWD6A.jpg"), // Sports Story
    (0x010068f00aa78000, "https://art.gametdb.com/switch/coverM/US/APN8A.jpg"), // Final Fantasy XV Pocket Edition HD
    (0x010018e011d92000, "https://art.gametdb.com/switch/coverM/US/AX7RA.jpg"), // Pokémon Shining Pearl
    (0x0100000011d90000, "https://art.gametdb.com/switch/coverM/US/AX7QA.jpg"), // Pokémon Brilliant Diamond
    (0x01003d200baa2000, "https://art.gametdb.com/switch/coverM/US/AQ42A.jpg"), // Pokémon Mystery Dungeon: Rescue Team DX
    (0x01007960049a0000, "https://art.gametdb.com/switch/coverM/US/AE98A.jpg"), // Bayonetta 2
    (0x01006d0017f7a000, "https://art.gametdb.com/switch/coverM/US/A8E6A.jpg"), // Mario & Luigi: Brothership
    (0x010015100b514000, "https://art.gametdb.com/switch/coverM/US/AQMXA.jpg"), // Super Mario Bros. Wonder
    (0x0100bc0018138000, "https://art.gametdb.com/switch/coverM/US/A8LUA.jpg"), // Super Mario RPG
    (0x010019401051c000, "https://art.gametdb.com/switch/coverM/US/AWN6A.jpg"), // Mario Strikers: Battle League
    (0x01004a4010fea000, "https://art.gametdb.com/switch/coverM/US/AXB7A.jpg"), // Bayonetta 3
    (0x010003f003a34000, "https://art.gametdb.com/switch/coverM/US/ADW2A.jpg"), // Pokémon: Let's Go, Pikachu!
    (0x0100187003a36000, "https://art.gametdb.com/switch/coverM/US/ADW3A.jpg"), // Pokémon: Let's Go, Eevee!
    (0x010051f0207b2000, "https://art.gametdb.com/switch/coverM/US/BLFGA.jpg"), // Tomodachi Life: Living the Dream
    (0x0100554023408000, "https://art.gametdb.com/switch/coverM/US/BPUJB.jpg"), // Pokémon FireRed (English)
    (0x01004b3023412000, "https://art.gametdb.com/switch/coverM/US/BPUJC.jpg"), // Pokémon FireRed (French)
    (0x01007f8023416000, "https://art.gametdb.com/switch/coverM/US/BPUJB.jpg"), // Pokémon FireRed (German)
    (0x010092302342a000, "https://art.gametdb.com/switch/coverM/US/BPUJB.jpg"), // Pokémon FireRed (Italian)
    (0x01006fa0233f8000, "https://art.gametdb.com/switch/coverM/JA/BPUJA.jpg"), // Pokémon FireRed (Japanese)
    (0x0100eb702342c000, "https://art.gametdb.com/switch/coverM/US/BPUJF.jpg"), // Pokémon FireRed (Spanish)
    (0x010034d02340e000, "https://art.gametdb.com/switch/coverM/US/BPUKB.jpg"), // Pokémon LeafGreen (English)
    (0x010087c02342e000, "https://art.gametdb.com/switch/coverM/US/BPUKC.jpg"), // Pokémon LeafGreen (French)
    (0x0100fd6023430000, "https://art.gametdb.com/switch/coverM/US/BPUKB.jpg"), // Pokémon LeafGreen (German)
    (0x01005c7023432000, "https://art.gametdb.com/switch/coverM/US/BPUKB.jpg"), // Pokémon LeafGreen (Italian)
    (0x0100f1e0233fa000, "https://art.gametdb.com/switch/coverM/JA/BPUKA.jpg"), // Pokémon LeafGreen (Japanese)
    (0x01002b5023434000, "https://art.gametdb.com/switch/coverM/US/BPUKF.jpg"), // Pokémon LeafGreen (Spanish)
    (0x0100a9400c9c2000, "https://art.gametdb.com/switch/coverM/US/ASA4A.jpg"), // Tokyo Mirage Sessions #FE Encore
    (0x010099c022b96000, "https://art.gametdb.com/switch/coverM/US/BN84A.jpg"), // Super Mario Galaxy
    (0x0100fd8022daa000, "https://art.gametdb.com/switch/coverM/US/BPDLA.jpg"), // Super Mario Galaxy 2
    (0x010074f013262000, "https://art.gametdb.com/switch/coverM/US/AZ3HA.jpg"), // Xenoblade Chronicles 3
    (0x0100e95004038000, "https://art.gametdb.com/switch/coverM/US/ADENB.jpg"), // Xenoblade Chronicles 2
    (0x010015e00a1f8000, "https://art.gametdb.com/switch/coverM/US/AECZA.jpg"), // Golf Story
    (0x01006b601380e000, "https://art.gametdb.com/switch/coverM/US/A2JYA.jpg"), // Kirby's Return to Dream Land Deluxe
    (0x0100f2c0115b6000, "https://art.gametdb.com/switch/coverM/US/AXN7A.jpg"), // The Legend of Zelda: Tears of the Kingdom
    (0x01007330027ee000, "https://art.gametdb.com/switch/coverM/US/BABBE.jpg"), // Ultra Street Fighter II: The Final Challengers
    (0x01009b90006dc000, "https://art.gametdb.com/switch/coverM/US/BAAQA.jpg"), // Super Mario Maker 2
    (0x0100c2500fc20000, "https://art.gametdb.com/switch/coverM/US/AV5JA.jpg"), // Splatoon 3
    (0x010049900f546000, "https://art.gametdb.com/switch/coverM/US/AVP3A.jpg"), // Super Mario 3D All-Stars
    (0x0100b7c00933a000, "https://art.gametdb.com/switch/coverM/US/AMPYA.jpg"), // Pikmin 4
    (0x010081b01777c000, "https://art.gametdb.com/switch/coverM/US/A7QPA.jpg"), // Theatrhythm Final Bar Line
    (0x0100d9f01d474000, "https://art.gametdb.com/switch/coverM/US/BFLTA.jpg"), // Rhythm Heaven Groove
    (0x01000f1021fb0000, "https://art.gametdb.com/switch/coverM/US/BNDYA.jpg"), // Dragon Quest Monsters: The Withered World
    (0x0100770008dd8000, "https://art.gametdb.com/switch/coverM/US/AAB7B.jpg"), // Monster Hunter Generations Ultimate
    (0x0100a250097f0000, "https://art.gametdb.com/switch/coverM/US/AM5WA.jpg"), // Dragon Ball FighterZ
    (0x0100c1f0051b6000, "https://art.gametdb.com/switch/coverM/US/AFWTA.jpg"), // Donkey Kong Country: Tropical Freeze
    (0x010012101468c000, "https://art.gametdb.com/switch/coverM/US/A3SDA.jpg"), // Metroid Prime Remastered
];
