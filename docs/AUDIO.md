# Audio

Sound files: **.wav** (8/16/24/32-bit, float) and **.ogg** (Ogg Vorbis).
WAV files are decoded when first played; OGG files are decoded while they
play, so long music costs little memory. The engine reads both itself (no
libraries).

## AudioSource nodes

| Node | Heard |
|---|---|
| `AudioSource` | the same everywhere: music, menu clicks |
| `AudioSource2D` | from its 2D position: louder near the middle of the screen, left or right |
| `AudioSource3D` | from its 3D position: louder near the current camera, from the side it is on |

Inspector settings:

- **Stream**: the .wav / .ogg file (drop one from the FileSystem).
- **Volume dB**: 0 = as recorded, -6 = half, -80 = silent.
- **Pitch Scale**: 2 = an octave higher and twice as fast.
- **Autoplay**: starts when the scene starts (or when the node is added).
- **Loop**: starts again at the end.
- **Bus**: the mixer bus it plays on.
- 2D/3D: **Unit Size** (full volume within it; twice as far = half as
  loud) and **Max Distance** (silent beyond; 0 = no limit). 2D distances
  are pixels, 3D distances meters.

In the scene file:

```
(name: "music", kind: AudioSource(stream: "music/theme.ogg", autoplay: true, loop: true, bus: "Music")),
(name: "engine", kind: AudioSource3D(stream: "sfx/engine.wav", loop: true, unit_size: 3), pos: (0, 1, 0)),
```

Old `AudioSource(sound: 3, volume: 0.5)` nodes load as AudioSource3D
without a file.

## Import settings

Right-click a .wav or .ogg file in FileSystem → **Import Settings…**:

- **Volume**: louder or quieter in dB (+6: about twice as loud).
- **Normalize**: its loudest moment at full volume first (quiet
  recordings), then Volume.
- **Trim Silence**: cut the silence at the start and end (a shot sound
  that starts at once).
- **Mono**: mix the channels into one (half the memory; 3D sounds are
  placed by the engine anyway).
- **Max Rate**: convert higher sample rates down (44100, 22050, 11025:
  less memory, a little less treble).

The file stays as it is; the settings go next to it as `shot.wav.import`
(`SoundImport(gain_db: -3, trim: true, mono: true)`), the game and the
editor's previews use them, and a running scene picks a change up. An Ogg
file with settings is read whole when the scene loads instead of streamed
(fine for effects; keep music without settings). Exported games carry
the `.import` files and use the same settings.

## Scripts

```
func ready():
    $Shot.connect("finished", self, "_on_shot_done")

func fire():
    $Shot.pitch_scale = randf_range(0.9, 1.1)
    $Shot.play()             # play(from_seconds) to start later in

func _on_shot_done():
    print("done")
```

- `play(from = 0)`, `stop()`, `is_playing()`; signal `finished()`.
- `play_at(position)`: one more copy of the source's sound, started at a
  world point (Vec3) with the source's volume, pitch and bus. It stays
  where it started and does not stop what the source (or an earlier copy)
  plays: bullet hits, footsteps, shell casings. Not stopped by `stop()`.
- Properties: `volume_db`, `pitch_scale`, `bus`, `playing` (read only).
- `play_sound("res://sfx/click.wav")`: a one-shot sound on the SFX bus.

## Buses

Sounds go into buses; each bus has a volume, mute, solo and effects, and
sends its sound on to another bus, ending in **Master**. The layout is
`default_bus_layout.rbus` at the project root; without it the buses are
Master, Music and SFX.

```
BusLayout(buses: [
    (name: "Master"),
    (name: "Music", volume_db: -6, send: "Master"),
    (name: "SFX", send: "Master"),
    (name: "Cave", send: "SFX", effects: [LowPass(cutoff: 1200), Reverb(room_size: 0.8, wet: 0.4)]),
])
```

Effects: `LowPass(cutoff, resonance)`, `HighPass(cutoff, resonance)`,
`Reverb(room_size, damping, wet, dry, width)`.

Volume sliders in a settings menu:

```
func _on_music_slider(value):           # 0..1
    Audio.set_bus_volume_db("Music", linear_to_db(value))
```

`Audio.set_bus_volume_db(bus, db)`, `Audio.get_bus_volume_db(bus)`,
`Audio.set_bus_mute(bus, on)`, `Audio.is_bus_mute(bus)`.

## Sound output

The game window (`rail-run`) and the editor's Game tab play through the
default sound device (WASAPI on Windows, CoreAudio on macOS, ALSA on Linux
via the `cpal` crate, in its own crate `rail-audio-device`; the engine
crates stay free of dependencies). Without a device the game runs silently
and says so once. The mixer follows the device's rate (44.1 or 48 kHz).

A silent build of the runner: `cargo build -p rail-run --no-default-features --features window`.
On Linux, building with sound needs the ALSA headers (`libasound2-dev`).

## The Audio tab

The bottom dock's **Audio** tab edits `default_bus_layout.rbus`: one strip
per bus with its volume slider (double-click: 0 dB), a level meter, **M**ute,
**S**olo, **B**ypass (effects off), where it sends to, and its effects (add,
change, remove). **Add Bus**, ◀ ▶ to reorder, 🗑 to remove (what sent to it
goes to Master); renaming a bus updates the buses that send to it. **Save**
writes the file, **Revert** drops the changes, **Reset** goes back to
Master, Music and SFX.

While the game runs in the Game tab, the meters show its sound and every
change is heard at once (Save to keep it).

Previews: **▶ Preview** on an AudioSource in the Inspector plays its sound
with its volume, pitch and bus; double-clicking a .wav/.ogg file in the
FileSystem plays it (again: stops it).
