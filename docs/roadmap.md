# Roadmap

What's planned, in order. The record of what was done and found, with the
measurements, is `docs/worklog.md`.

## Next

1. **Per-game profiles.** One `games/<title id>.toml` per game: name,
   tested versions, the recompile config (extra functions, jump tables,
   skips), runtime quirks (continue-past-the-title timing, present
   interval, crop rules), prompt-icon hashes, status and the checkpoints
   it was tested against. Homeport's list, the README's table and the
   runner read it. Game-specific code paths become "if the profile says
   so".
2. **Per-function patches** in the profile: replace a guest function with
   a host implementation (the standard tool for game-specific fixes).
3. **Regression runs:** `tools/bench` (frame times for fixed settings) and a
   golden-frame check (screenshot hashes at known frames of a scripted run)
   so a change that breaks rendering shows before anyone plays.
4. **A second game**, following docs/process.md, to prove the pipeline.
5. **Releases:** a public home for the update feed, then 0.1.0.

## Later

- Shaders inside compressed archives (Oodle) prepared ahead of play.
- Steam Deck: cheaper draw preparation (the GPU thread is at its limit in
  busy areas).
- Game updates and DLC tried on real dumps; DLC code is set aside in
  commit 7bfc3f3.
- Smooth 60 (interpolated frames), parked in `docs/smooth60`.
- Signing the Windows build.
- Steam Deck: Homeport could keep the Deck awake while it prepares
  (a sleep inhibitor), and say how long is left.
