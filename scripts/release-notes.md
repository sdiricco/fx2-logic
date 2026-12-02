macOS (Apple silicon and Intel): signed with a Developer ID and notarized by Apple.

Requires `sigrok-cli` for capturing (`brew install sigrok-cli`, installed automatically with the Homebrew cask).

Install: `brew install --cask sdiricco/probescope/probescope`, or open the .dmg and drag Probescope to Applications.

**New in 0.2.0** (FX2 Logic is now Probescope):
- Any sigrok device: device menu with Scan, and "Other device…" for serial and network instruments.
- Up to 64 logic channels; analog channels with min/max rendering and min, max, peak-peak, mean, RMS and frequency.
- Opens sigrok / PulseView session files (.sr). Captures are saved as .psc; old .fx2l files still open.
- `--measure <device> <rate> <seconds>` prints the measurements without opening a window.
- Fix: the FX2 analyzer is briefly "not found" right after a scan while it reloads its firmware; the app now retries.
