# Animal Crossing 3.0.3: problems seen in play

Found while testing a second resident moving in (PC, windowed, 3.0.3 with
all DLC). Status as of the fixes on master.

| # | Problem | Status |
|---|---|---|
| 1 | Arrival cutscene (flying in) doesn't play properly | Fixed (renders cleanly from a new island) |
| 2 | Cutscene lighting pink/purple, black shapes over the plaza | Fixed (a test build without the shader translator; clean with it) |
| 3 | Weeds/grass only drawn in the centre at full screen | Fixed (whole screen at 2x resolution scale) |
| 4 | Campfire flat with a hard edge | Fixed: a vertex shader's storage buffers are bound by their NVN index (from the c0 descriptor offset), not the translator's numbering; the flame read its particle UVs from the wrong buffer. Same in 1.0.0 |
| 5 | Item in hands (the bag) solid black | Likely #2's cause; to confirm in the intro |
| 6 | Black screen loading as player 1 | Gone |
| 7 | Jagged edges | FXAA added (on by default, Graphics menu) |
| 8 | Ground white/cyan, wrong colour | Fixed: vertex inputs with no attribute read zero (the ground read leftover data as a colour) |
| 9 | Pink lighting flashes | Fixed with #8 (the ground flipped colour frame to frame) |
| 10 | Title villager with a broken face | Fixed (correct face, blinks) |
| 11 | Airport interior black | Fixed: 3D texture slices render through 2D views (the colour grading cube) |
